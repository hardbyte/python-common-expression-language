//! CEL functions implemented by Python callables.

use crate::{RustyCelType, RustyPyType};
use ::cel::common::value::CowVal;
use ::cel::objects::TryIntoValue;
use ::cel::{Context as CelContext, Env, ExecutionError, FunctionContext, Value};
use log::warn;
use pyo3::prelude::*;
use pyo3::types::PyTuple;
use std::sync::{Arc, LazyLock};

/// A CEL function as a [`CelContext`] holds it. It borrows its arguments for as long as
/// its result, so it can return one of them uncopied.
type ContextFunction = Box<
    dyn for<'context, 'call> Fn(
            &mut FunctionContext<'context, 'call>,
        ) -> Result<CowVal<'context, 'call>, ExecutionError>
        + Send
        + Sync,
>;

/// An environment that declares nothing, used while registering functions. See
/// [`register`].
static EMPTY_ENV: LazyLock<Arc<Env>> = LazyLock::new(|| Arc::new(Env::default()));

/// Registers `function` as the CEL function `name` on `environment`.
///
/// It receives the target of a method call as its first argument, so it can be called as
/// either `f(x, y)` or `x.f(y)`. That matches CEL's "receiver call is sugar for a function
/// call with the receiver as the first argument" semantics and the way the standard
/// library extensions (e.g. `list.contains(x)`, `"s".charAt(i)`) are written.
///
/// A function may share its name with a built-in: the built-in's own overloads
/// win, and `function` handles every other argument type. That is how
/// `cel.stdlib` adds `contains` for lists. `add_function` refuses such names, but
/// evaluation still falls back to them, so functions are added while the context
/// holds an environment that declares nothing.
pub(crate) fn register<F>(environment: &mut CelContext<'_, '_>, name: &str, function: F)
where
    F: for<'b, 'v> Fn(Vec<CowVal<'b, 'v>>) -> Result<CowVal<'b, 'v>, ExecutionError>
        + Send
        + Sync
        + 'static,
{
    let function: ContextFunction = Box::new(move |ftx| {
        let mut args = Vec::with_capacity(ftx.args.len() + 1);
        args.extend(ftx.this.take());
        args.append(&mut ftx.args);
        function(args)
    });
    let env = replace_env(environment, EMPTY_ENV.clone());
    let added = environment.add_function(name, function);
    replace_env(environment, env);
    debug_assert!(added.is_ok(), "an empty environment declares no overloads");
}

/// Registers the Python callable `function` as the CEL function `name` on `environment`.
pub(crate) fn register_python(
    environment: &mut CelContext<'_, '_>,
    name: &str,
    function: Py<PyAny>,
) {
    let function_name = name.to_owned();
    register(environment, name, move |args| {
        call(&function_name, &function, args)
    });
}

/// Calls the Python callable `function`, the CEL function `name`, with `args`.
pub(crate) fn call<'b, 'v>(
    name: &str,
    function: &Py<PyAny>,
    args: Vec<CowVal<'b, 'v>>,
) -> Result<CowVal<'b, 'v>, ExecutionError> {
    let error = |message: String| ExecutionError::FunctionError {
        function: name.to_owned(),
        message,
    };
    let mut cel_args: Vec<Value> = Vec::with_capacity(args.len());
    for arg in &args {
        cel_args.push(arg.as_ref().try_into()?);
    }

    let result = Python::attach(|py| {
        let mut py_args = Vec::with_capacity(cel_args.len());
        for cel_value in cel_args {
            let py_arg = RustyCelType(cel_value)
                .into_pyobject(py)
                .map_err(|e| error(format!("Failed to convert argument to Python: {e}")))?
                .into_any()
                .unbind();
            py_args.push(py_arg);
        }

        let py_args_tuple = PyTuple::new(py, py_args)
            .map_err(|e| error(format!("Failed to create arguments tuple: {e}")))?;

        let py_result = function.call1(py, py_args_tuple).map_err(|e| {
            warn!("Python function '{name}' failed: {e}");
            error(format!("Python function call failed: {e}"))
        })?;

        RustyPyType(py_result.bind(py))
            .try_into_value()
            .map_err(|e| error(format!("Failed to convert Python result to CEL value: {e}")))
    })?;
    Ok(CowVal::Owned(result.try_into()?))
}

/// Swaps the [`Env`] of a root context, returning the previous one.
fn replace_env(environment: &mut CelContext<'_, '_>, env: Arc<Env>) -> Arc<Env> {
    match environment {
        CelContext::Root { env: current, .. } => std::mem::replace(current, env),
        _ => unreachable!("functions are only registered on root contexts"),
    }
}
