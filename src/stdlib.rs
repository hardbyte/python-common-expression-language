//! Native implementations of the functions in `cel.stdlib`.
//!
//! `cel.stdlib` registers its functions by name on a [`Context`](crate::context::Context),
//! each with a Python implementation. For the functions here, a call whose argument types
//! have an overload in cel's own extension libraries runs that overload instead, which
//! avoids converting the arguments to Python and back. That is faster, and keeps
//! distinctions Python does not have, such as `int` and `uint`.
//!
//! The extensions are not declared on the environment expressions are evaluated in: a
//! `Context` opts in to them by name, a function added later under the same name has to
//! replace them, and `cel.stdlib` allows both `x.f(y)` and `f(x, y)` where the extensions
//! declare only one of the two.

use crate::python_function;
use ::cel::common::functions::Function;
use ::cel::common::types::{CelInt, CelList, Kind};
use ::cel::common::value::{CowVal, Val};
use ::cel::{extensions, Context as CelContext, Env, ExecutionError};
use pyo3::prelude::*;
use std::sync::LazyLock;

/// The most elements `lists.range` creates, the default of cel's own `lists.range`.
const MAX_RANGE_SIZE: i64 = 1_000_000;

/// The overloads of cel's extension libraries, and nothing else.
static EXTENSIONS_ENV: LazyLock<Env> = LazyLock::new(|| {
    let mut env = Env::default();
    env.add_extension(extensions::strings)
        .and_then(|()| env.add_extension(extensions::math))
        .and_then(|()| env.add_extension(extensions::sets))
        .and_then(|()| env.add_extension(extensions::encoders))
        .and_then(|()| env.add_extension(extensions::lists))
        .expect("the extensions do not clash with each other");
    env
});

/// Registers the `cel.stdlib` function `name`, implemented by cel's extension libraries
/// where they have an overload for the arguments, and by `fallback` otherwise.
pub(crate) fn register(environment: &mut CelContext<'_, '_>, name: &str, fallback: Py<PyAny>) {
    let function_name = name.to_owned();
    python_function::register(environment, name, move |args| {
        let args = match call_native(&function_name, args) {
            Ok(result) => return result,
            Err(args) => args,
        };
        python_function::call(&function_name, &fallback, args)
    });
}

/// Calls the native overload of `name` for `args`, or gives `args` back if there is none.
fn call_native<'b, 'v>(
    name: &str,
    args: Vec<CowVal<'b, 'v>>,
) -> Result<Result<CowVal<'b, 'v>, ExecutionError>, Vec<CowVal<'b, 'v>>> {
    let (name, args) = match name {
        "lists.range" => return range(args),
        "max" | "math.greatest" if are_numbers(&args) => ("math.@max", pack_numbers(args)),
        "min" | "math.least" if are_numbers(&args) => ("math.@min", pack_numbers(args)),
        "max" | "min" | "math.greatest" | "math.least" => return Err(args),
        // The native overload takes any list, but fails unless its elements are of one
        // comparable type. Python also sorts ints among doubles, and lists.
        "sort" if !is_sortable(&args) => return Err(args),
        _ => (name, args),
    };
    match find_overload(name, &args) {
        Some(overload) => Ok(overload(args)),
        None => Err(args),
    }
}

fn find_overload(name: &str, args: &[CowVal<'_, '_>]) -> Option<Function> {
    let function = EXTENSIONS_ENV.function(name)?;
    function
        .find_overload(true, args)
        .or_else(|| function.find_overload(false, args))
}

/// Whether `args` are numbers, or one list of numbers.
fn are_numbers(args: &[CowVal<'_, '_>]) -> bool {
    match args {
        [] => false,
        [list] if list.as_ref().as_iterable().is_some() => {
            is_list(list.as_ref()) && all_elements(list.as_ref(), is_number)
        }
        args => args.iter().all(|arg| is_number(arg.as_ref())),
    }
}

/// `args` as the native `math.@max` and `math.@min` take them: at most two numbers, or a
/// list of them.
fn pack_numbers<'b, 'v>(args: Vec<CowVal<'b, 'v>>) -> Vec<CowVal<'b, 'v>> {
    if args.len() <= 2 {
        return args;
    }
    let numbers: Vec<Box<dyn Val + 'v>> = args
        .into_iter()
        .map(|arg| arg.as_ref().clone_as_boxed())
        .collect();
    vec![CowVal::owned(CelList::from(numbers))]
}

/// Whether the one argument is a list the native `sort` can sort.
fn is_sortable(args: &[CowVal<'_, '_>]) -> bool {
    let [list] = args else { return false };
    let Some(elements) = list.as_ref().as_iterable() else {
        return false;
    };
    let mut elements = elements.iter();
    let Some(first) = elements.next() else {
        return true;
    };
    first.as_comparer().is_some()
        && all_elements(list.as_ref(), |element| {
            element.get_type() == first.get_type()
        })
}

fn all_elements(list: &dyn Val, predicate: impl Fn(&dyn Val) -> bool) -> bool {
    let Some(list) = list.as_iterable() else {
        return false;
    };
    let mut elements = list.iter();
    while let Some(element) = elements.next() {
        if !predicate(element) {
            return false;
        }
    }
    true
}

fn is_list(value: &dyn Val) -> bool {
    value.get_type().kind() == Kind::List
}

fn is_number(value: &dyn Val) -> bool {
    matches!(
        value.get_type().kind(),
        Kind::Int | Kind::UInt | Kind::Double
    )
}

/// `lists.range(n)`. cel's own is a closure, which an [`Env`] does not hand out.
fn range<'b, 'v>(
    args: Vec<CowVal<'b, 'v>>,
) -> Result<Result<CowVal<'b, 'v>, ExecutionError>, Vec<CowVal<'b, 'v>>> {
    let size = match args.as_slice() {
        [size] => size.as_ref().downcast_ref::<CelInt>().map(|n| *n.inner()),
        _ => None,
    };
    let Some(size) = size else { return Err(args) };
    if !(0..=MAX_RANGE_SIZE).contains(&size) {
        return Ok(Err(ExecutionError::function_error(
            "lists.range",
            format!("size must be between 0 and {MAX_RANGE_SIZE}, got {size}"),
        )));
    }
    let elements: Vec<Box<dyn Val + 'v>> = (0..size)
        .map(|i| Box::new(CelInt::from(i)) as Box<dyn Val + 'v>)
        .collect();
    Ok(Ok(CowVal::owned(CelList::from(elements))))
}
