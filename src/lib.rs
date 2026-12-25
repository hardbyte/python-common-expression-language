mod context;

use ::cel::common::value::CowVal;
use ::cel::context::VariableResolver;
use ::cel::extensions;
use ::cel::objects::{Key, OptionalValue, TryIntoValue};
use ::cel::{
    Context as CelContext, Env, ExecutionError, FunctionContext, Interrupt, Program, Value,
};
use log::warn;
use pyo3::exceptions::{
    PyIndexError, PyKeyError, PyOverflowError, PyRuntimeError, PyTimeoutError, PyTypeError,
    PyValueError, PyZeroDivisionError,
};
use pyo3::prelude::*;
use pyo3::BoundObject;
use std::panic::{self, AssertUnwindSafe};

use chrono::{DateTime, Duration as ChronoDuration, Offset, TimeZone};
use pyo3::types::{PyBool, PyBytes, PyDict, PyList, PyMapping, PyTuple, PyType, PyTypeMethods};
use pyo3::PyTypeInfo;

use std::collections::HashMap;
use std::error::Error;
use std::fmt;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, LazyLock};
use std::time::{Duration, Instant};

/// The CEL standard-library environment (built-in functions, overloads and
/// macros), built once and shared across every parse and evaluation.
///
/// It also declares the extensions that work through macros: `cel.bind` and the
/// two-variable comprehensions. A macro is expanded while parsing, when there is no
/// `Context` to opt in from, so these are always available.
///
/// `Context::default()` rebuilds `Env::stdlib()` on each call, which re-registers
/// every built-in overload. Since the standard library never changes, we build it
/// a single time and hand out cheap `Arc` clones via [`stdlib_env`], letting
/// `evaluate()` and `Program.execute()` reuse the same environment. User-supplied
/// variables and functions still live on the per-call `Context`, so this sharing
/// is safe and has no observable effect beyond being faster.
static STDLIB_ENV: LazyLock<Arc<Env>> = LazyLock::new(|| {
    let mut env = Env::stdlib();
    env.add_extension(extensions::bindings)
        .and_then(|()| env.add_extension(extensions::two_var_comprehensions))
        .expect("the extensions do not clash with the standard library");
    Arc::new(env)
});

/// Returns a cheap `Arc` clone of the shared standard-library [`Env`].
fn stdlib_env() -> Arc<Env> {
    STDLIB_ENV.clone()
}

/// An environment that declares nothing, used while registering functions. See
/// [`register_python_function`].
static EMPTY_ENV: LazyLock<Arc<Env>> = LazyLock::new(|| Arc::new(Env::default()));

/// Builds a fresh execution environment backed by the shared standard library.
pub(crate) fn new_environment() -> CelContext<'static, 'static> {
    CelContext::with_env(stdlib_env())
}

/// Compile-time proof that the cel-rust types this module shares between threads
/// are `Send + Sync`. Free-threaded Python loads this module without a GIL (see the
/// `gil_used` declaration on the module), so a `Context` cached in an `Arc` and a
/// `Program` held by several threads must be sound to share. cel-rust guarantees
/// this today (`Val`, `Function` and `VariableResolver` all require it); if an
/// upstream release drops the bound, this fails to build instead of letting a data
/// race into a `cp314t` wheel.
const _: fn() = || {
    fn assert_send_sync<T: Send + Sync>() {}
    assert_send_sync::<Program>();
    assert_send_sync::<CelContext<'static, 'static>>();
    assert_send_sync::<Value>();
    assert_send_sync::<Env>();
};

/// A compiled CEL program that can be executed multiple times with different contexts.
///
/// This is useful when you need to evaluate the same expression many times with different
/// variable bindings. Compiling once and executing multiple times is significantly faster
/// than calling `evaluate()` repeatedly.
///
/// # Example
///
/// ```python
/// from cel import compile
///
/// # Compile once
/// program = compile("price * quantity > 100")
///
/// # Execute many times with different contexts
/// result1 = program.execute({"price": 10, "quantity": 20})  # True
/// result2 = program.execute({"price": 5, "quantity": 10})   # False
/// ```
// `frozen`: a compiled program never changes after construction, so Python may share
// it between threads without PyO3's per-access borrow tracking.
#[pyclass(name = "Program", frozen)]
struct PyProgram {
    program: Program,
    source: String,
}

#[pymethods]
impl PyProgram {
    /// Execute the compiled program with the given context.
    ///
    /// Args:
    ///     context: Optional evaluation context (dict or Context object)
    ///     timeout: Longest time to evaluate for, in seconds
    ///     max_iterations: Most macro iterations to run, over the whole expression
    ///
    /// Returns:
    ///     The result of the expression evaluation
    ///
    /// Raises:
    ///     TimeoutError: If `timeout` seconds pass before the evaluation finishes
    ///     RuntimeError: If the evaluation needs more than `max_iterations`
    #[pyo3(signature = (context=None, *, timeout=None, max_iterations=None))]
    fn execute(
        &self,
        context: Option<&Bound<'_, PyAny>>,
        timeout: Option<f64>,
        max_iterations: Option<u64>,
    ) -> PyResult<Py<PyAny>> {
        let limits = Limits::new(timeout, max_iterations)?;
        execute_compiled_program(&self.program, &self.source, context, limits)
    }

    /// The variable names referenced by this expression.
    ///
    /// This performs static analysis of the compiled expression without
    /// evaluating it, returning the names of the variables the expression
    /// reads. Useful for validating that a context supplies everything an
    /// expression needs, or for restricting which variables an expression may
    /// touch.
    ///
    /// Note: names bound by comprehension macros (the ``x`` in
    /// ``[1, 2].map(x, x * 2)``) or by ``cel.bind`` are left out, since the
    /// context does not supply them.
    ///
    /// Returns:
    ///     A sorted list of referenced variable names.
    fn variables(&self) -> Vec<String> {
        let mut names: Vec<String> = self
            .program
            .references()
            .variables()
            .into_iter()
            .map(|s| s.to_string())
            .collect();
        names.sort();
        names
    }

    /// The function names referenced by this expression.
    ///
    /// This performs static analysis of the compiled expression without
    /// evaluating it. Both named functions (``size``, ``startsWith``) and the
    /// CEL operator overload identifiers for operators used in the expression
    /// (e.g. ``_+_`` or ``_>_``) are included.
    ///
    /// Returns:
    ///     A sorted list of referenced function/operator names.
    fn functions(&self) -> Vec<String> {
        let mut names: Vec<String> = self
            .program
            .references()
            .functions()
            .into_iter()
            .map(|s| s.to_string())
            .collect();
        names.sort();
        names
    }

    /// Static analysis of the names this expression references.
    ///
    /// Returns:
    ///     A dict with two keys, ``"variables"`` and ``"functions"``, each
    ///     mapping to a sorted list of names. Equivalent to calling
    ///     :meth:`variables` and :meth:`functions`.
    fn references<'py>(&self, py: Python<'py>) -> PyResult<Bound<'py, PyDict>> {
        let dict = PyDict::new(py);
        dict.set_item("variables", self.variables())?;
        dict.set_item("functions", self.functions())?;
        Ok(dict)
    }

    /// The original CEL source this program was compiled from.
    #[getter]
    fn source(&self) -> &str {
        &self.source
    }

    fn __repr__(&self) -> String {
        format!("Program({:?})", self.source)
    }
}

/// A CEL optional value wrapper for Python.
#[pyclass(name = "OptionalValue", frozen)]
struct PyOptionalValue {
    value: Option<Value>,
}

impl PyOptionalValue {
    fn to_cel_value(&self) -> Value {
        match &self.value {
            Some(value) => Value::Opaque(Arc::new(OptionalValue::of(value.clone()))),
            None => Value::Opaque(Arc::new(OptionalValue::none())),
        }
    }
}

#[pymethods]
impl PyOptionalValue {
    #[classmethod]
    fn of(_cls: &Bound<'_, PyType>, value: &Bound<'_, PyAny>) -> PyResult<Self> {
        let value = RustyPyType(value)
            .try_into_value()
            .map_err(|e| PyValueError::new_err(e.to_string()))?;
        Ok(Self { value: Some(value) })
    }

    #[classmethod]
    fn none(_cls: &Bound<'_, PyType>) -> Self {
        Self { value: None }
    }

    fn has_value(&self) -> bool {
        self.value.is_some()
    }

    fn value(&self, py: Python<'_>) -> PyResult<Py<PyAny>> {
        match &self.value {
            Some(value) => RustyCelType(value.clone())
                .into_pyobject(py)
                .map(|obj| obj.unbind()),
            None => Err(PyValueError::new_err("optional.none() dereference")),
        }
    }

    fn or_value(&self, default: &Bound<'_, PyAny>, py: Python<'_>) -> PyResult<Py<PyAny>> {
        match &self.value {
            Some(value) => RustyCelType(value.clone())
                .into_pyobject(py)
                .map(|obj| obj.unbind()),
            None => Ok(default.clone().unbind()),
        }
    }

    fn or_optional(&self, other: PyRef<'_, PyOptionalValue>) -> PyOptionalValue {
        if self.value.is_some() {
            PyOptionalValue {
                value: self.value.clone(),
            }
        } else {
            PyOptionalValue {
                value: other.value.clone(),
            }
        }
    }

    fn __bool__(&self) -> bool {
        self.value.is_some()
    }

    fn __repr__(&self) -> String {
        match &self.value {
            Some(value) => format!("OptionalValue({value:?})"),
            None => "OptionalValue.none()".to_string(),
        }
    }
}

/// Compile a CEL expression into a reusable Program object.
///
/// This function parses and compiles a CEL expression, returning a Program object
/// that can be executed multiple times with different contexts. This is more efficient
/// than calling `evaluate()` repeatedly with the same expression.
///
/// Args:
///     expression: The CEL expression to compile
///
/// Returns:
///     A compiled Program object
///
/// Raises:
///     ValueError: If the expression has syntax errors or is malformed
///
/// Example:
///     >>> from cel import compile
///     >>> program = compile("x + y")
///     >>> program.execute({"x": 1, "y": 2})
///     3
///     >>> program.execute({"x": 10, "y": 20})
///     30
#[pyfunction]
fn compile(py: Python<'_>, expression: String) -> PyResult<PyProgram> {
    let program = compile_program(py, &expression)?;
    Ok(PyProgram {
        program,
        source: expression,
    })
}

/// Expressions shorter than this (in bytes) are parsed with the GIL held.
///
/// A short parse costs about as much as re-acquiring a contended GIL, so
/// releasing it for one is a net loss under contention. Parse time grows with
/// expression length, which makes length a safe gate: erring long only forgoes a
/// speedup. Benchmarks behind the bound are in issue #45.
const PARSE_DETACH_MIN_LEN: usize = 32;

/// Parses `expression`, turning both parse errors and parser panics into
/// `ValueError` so callers can rely on one exception type for a bad expression.
///
/// The parse is pure Rust and cannot call back into Python, so it runs with the
/// GIL released unless the expression is too short for that to pay off.
/// `catch_unwind` sits inside the detached region so a parser panic is caught
/// before control crosses back through PyO3's re-attach guard. Errors are rendered
/// inside it too.
fn compile_program(py: Python<'_>, expression: &str) -> PyResult<Program> {
    let env = &*STDLIB_ENV;
    let parse = || {
        panic::catch_unwind(AssertUnwindSafe(|| {
            env.compile(expression).map_err(|e| e.to_string())
        }))
    };
    let parsed = if expression.len() >= PARSE_DETACH_MIN_LEN {
        py.detach(parse)
    } else {
        parse()
    };
    parsed
        .map_err(|_| {
            warn!("CEL parser panic for expression: '{}'", expression);
            PyValueError::new_err(format!(
                "Failed to parse expression '{expression}': Invalid syntax or malformed string"
            ))
        })?
        .map_err(|e| {
            PyValueError::new_err(format!("Failed to parse expression '{expression}': {e}"))
        })
}

#[derive(Debug)]
struct RustyCelType(Value);

impl<'py> IntoPyObject<'py> for RustyCelType {
    type Target = PyAny;
    type Output = Bound<'py, Self::Target>;
    type Error = PyErr;

    fn into_pyobject(self, py: Python<'py>) -> Result<Self::Output, Self::Error> {
        let obj = match self {
            // Primitive Types
            RustyCelType(Value::Null) => py.None().into_bound(py),
            RustyCelType(Value::Bool(b)) => PyBool::new(py, b).into_bound().into_any(),
            RustyCelType(Value::Int(i64)) => i64.into_pyobject(py)?.into_any(),
            RustyCelType(Value::UInt(u64)) => u64.into_pyobject(py)?.into_any(),
            RustyCelType(Value::Float(f)) => f.into_pyobject(py)?.into_any(),
            RustyCelType(Value::Timestamp(ts)) => ts.into_pyobject(py)?.into_any(),
            RustyCelType(Value::Duration(d)) => d.into_pyobject(py)?.into_any(),
            RustyCelType(Value::String(s)) => s.as_ref().to_string().into_pyobject(py)?.into_any(),
            RustyCelType(Value::List(val)) => {
                let list = PyList::empty(py);
                for v in val.as_ref().iter() {
                    let item = RustyCelType(v.clone()).into_pyobject(py)?;
                    list.append(&item)?;
                }
                list.into_any()
            }
            RustyCelType(Value::Bytes(val)) => PyBytes::new(py, &val).into_any(),

            RustyCelType(Value::Map(val)) => {
                // Create a PyDict with the converted Python key and values.
                let python_dict = PyDict::new(py);

                for (k, v) in val.map.as_ref().iter() {
                    // Key is an enum with String, Uint, Int and Bool variants. Value is any RustyCelType
                    let key = match k {
                        Key::String(s) => s.as_ref().into_pyobject(py)?.into_any(),
                        Key::Uint(u64) => u64.into_pyobject(py)?.into_any(),
                        Key::Int(i64) => i64.into_pyobject(py)?.into_any(),
                        Key::Bool(b) => PyBool::new(py, *b).into_bound().into_any(),
                    };
                    let value = RustyCelType(v.clone()).into_pyobject(py)?;
                    python_dict.set_item(&key, &value)?;
                }

                python_dict.into_any()
            }

            RustyCelType(Value::Opaque(opaque)) => {
                if opaque.runtime_type_name() == "optional_type" {
                    if let Some(optional) = opaque.downcast_ref::<OptionalValue>() {
                        Py::new(
                            py,
                            PyOptionalValue {
                                value: optional.value().cloned(),
                            },
                        )?
                        .into_bound(py)
                        .into_any()
                    } else {
                        format!("{:?}", Value::Opaque(opaque.clone()))
                            .into_pyobject(py)?
                            .into_any()
                    }
                } else {
                    format!("{:?}", Value::Opaque(opaque.clone()))
                        .into_pyobject(py)?
                        .into_any()
                }
            }

            // Turn everything else into a String:
            nonprimitive => format!("{nonprimitive:?}").into_pyobject(py)?.into_any(),
        };
        Ok(obj)
    }
}

#[derive(Debug)]
struct RustyPyType<'a>(&'a Bound<'a, PyAny>);

/// Deepest container nesting accepted when converting a Python value to CEL.
///
/// The conversion is recursive, and so are the drop of the result and its
/// conversion back to Python, so the depth has to be bounded here for all of them.
///
/// Each level costs up to about 1.5 KiB of stack in a release build on x86-64, so
/// this limit fits in a 256 KiB thread. It is also serde_json's default limit.
const MAX_CONVERSION_DEPTH: usize = 128;

#[derive(Debug, PartialEq, Clone)]
pub enum CelError {
    ConversionError(String),
    /// Containers nested deeper than [`MAX_CONVERSION_DEPTH`], or a container
    /// that contains itself.
    NestingTooDeep,
}

impl CelError {
    /// Prefixes a conversion error with where it happened. `NestingTooDeep` is
    /// passed on as it is: it would otherwise collect one prefix per level.
    fn within(self, what: &str) -> Self {
        match self {
            CelError::NestingTooDeep => self,
            e => CelError::ConversionError(format!("{what}: {e}")),
        }
    }
}

impl fmt::Display for CelError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            CelError::ConversionError(msg) => write!(f, "Conversion Error: {msg}"),
            CelError::NestingTooDeep => write!(
                f,
                "Conversion Error: value is nested more than {MAX_CONVERSION_DEPTH} levels deep or contains itself"
            ),
        }
    }
}
impl Error for CelError {}

impl<'a> RustyPyType<'a> {
    fn key_from_py(key: &Bound<'_, PyAny>) -> Result<Key, CelError> {
        if key.is_none() {
            return Err(CelError::ConversionError(
                "None cannot be used as a key in dictionaries".to_string(),
            ));
        }

        if let Ok(k) = key.extract::<i64>() {
            Ok(Key::Int(k))
        } else if let Ok(k) = key.extract::<u64>() {
            Ok(Key::Uint(k))
        } else if let Ok(k) = key.extract::<bool>() {
            Ok(Key::Bool(k))
        } else if let Ok(k) = key.extract::<String>() {
            Ok(Key::String(k.into()))
        } else {
            Err(CelError::ConversionError(
                "Failed to convert Python mapping key to Key".to_string(),
            ))
        }
    }

    fn mapping_to_value(mapping: &Bound<'_, PyMapping>, depth: usize) -> Result<Value, CelError> {
        let keys = mapping
            .keys()
            .map_err(|e| CelError::ConversionError(format!("Failed to read mapping keys: {e}")))?;

        let mut map: HashMap<Key, Value> = HashMap::new();
        for key in keys.iter() {
            let key_converted = Self::key_from_py(&key)?;
            let value = mapping.get_item(&key).map_err(|e| {
                CelError::ConversionError(format!("Failed to read mapping item: {e}"))
            })?;
            let value_converted = RustyPyType(&value)
                .convert(depth + 1)
                .map_err(|e| e.within("Failed to convert mapping value"))?;
            map.insert(key_converted, value_converted);
        }

        Ok(Value::Map(map.into()))
    }
}

/// Bridges a Python callable to cel-rust's `VariableResolver` trait so users
/// can resolve variables lazily on demand instead of materializing them up front.
///
/// The callback receives the variable name as a string and returns either a
/// supported Python value or `None` (meaning "not handled — fall back to the
/// statically-defined variables map"). Any exception raised by the callback
/// is treated as "not handled" and a warning is logged.
struct PyVariableResolver {
    callback: Py<PyAny>,
}

impl VariableResolver for PyVariableResolver {
    fn resolve<'b>(&'b self, variable: &str) -> Option<CowVal<'b, 'b>> {
        // For `a.b.c` CEL looks up the qualified names `a.b.c` and `a.b` before `a`.
        // The callback is documented to receive plain variable names only.
        if variable.contains('.') {
            return None;
        }
        let value: Value = Python::attach(|py| {
            let result = match self.callback.call1(py, (variable,)) {
                Ok(r) => r,
                Err(e) => {
                    warn!("Variable resolver raised for '{variable}': {e}");
                    return None;
                }
            };
            if result.is_none(py) {
                return None;
            }
            let bound = result.bind(py);
            match RustyPyType(bound).try_into_value() {
                Ok(v) => Some(v),
                Err(e) => {
                    warn!("Variable resolver for '{variable}' returned an unsupported value: {e}");
                    None
                }
            }
        })?;
        match value.try_into() {
            Ok(value) => Some(CowVal::Owned(value)),
            Err(e) => {
                warn!("Variable resolver for '{variable}' returned an unsupported value: {e}");
                None
            }
        }
    }
}

/// Registers a Python callable as the CEL function `function_name` on `environment`.
///
/// The wrapper takes the raw `FunctionContext` (rather than the `Arguments`
/// extractor) so that method-call syntax works: when an expression calls
/// `target.func(a, b)`, CEL puts `target` in `ftx.this` and `[a, b]` in
/// `ftx.args`. Prepending `this` to the argument list means the Python function
/// receives `(target, a, b)`, so a Python function `f(x, y)` can be invoked as
/// either `f(x, y)` or `x.f(y)` — matching CEL's "receiver call is sugar for a
/// function call with the receiver as the first argument" semantics and the way
/// the standard library extensions (e.g. `list.contains(x)`, `"s".charAt(i)`)
/// are written.
///
/// A function may share its name with a built-in: the built-in's own overloads
/// win, and the Python function handles every other argument type. That is how
/// `cel.stdlib` adds `contains` for lists. `add_function` refuses such names, but
/// evaluation still falls back to them, so functions are added while the context
/// holds an environment that declares nothing.
pub(crate) fn register_python_function(
    environment: &mut CelContext<'_, '_>,
    function_name: &str,
    py_func: Py<PyAny>,
) {
    let func_name = function_name.to_string();
    let env = replace_env(environment, EMPTY_ENV.clone());
    let added = environment.add_function(
        function_name,
        move |ftx: &FunctionContext| -> Result<Value, ExecutionError> {
            // Collect the CEL argument values: the method target (if this was a
            // receiver-style call) first, then the explicit arguments.
            let mut cel_args: Vec<Value> = Vec::with_capacity(ftx.args.len() + 1);
            if let Some(this) = &ftx.this {
                cel_args.push(this.as_ref().try_into()?);
            }
            for arg in ftx.args.iter() {
                cel_args.push(arg.as_ref().try_into()?);
            }

            Python::attach(|py| {
                let mut py_args = Vec::with_capacity(cel_args.len());
                for cel_value in cel_args {
                    let py_arg = RustyCelType(cel_value)
                        .into_pyobject(py)
                        .map_err(|e| ExecutionError::FunctionError {
                            function: func_name.clone(),
                            message: format!("Failed to convert argument to Python: {e}"),
                        })?
                        .into_any()
                        .unbind();
                    py_args.push(py_arg);
                }

                let py_args_tuple =
                    PyTuple::new(py, py_args).map_err(|e| ExecutionError::FunctionError {
                        function: func_name.clone(),
                        message: format!("Failed to create arguments tuple: {e}"),
                    })?;

                let py_result = py_func.call1(py, py_args_tuple).map_err(|e| {
                    warn!("Python function '{}' failed: {}", func_name, e);
                    ExecutionError::FunctionError {
                        function: func_name.clone(),
                        message: format!("Python function call failed: {e}"),
                    }
                })?;

                RustyPyType(py_result.bind(py))
                    .try_into_value()
                    .map_err(|e| ExecutionError::FunctionError {
                        function: func_name.clone(),
                        message: format!("Failed to convert Python result to CEL value: {e}"),
                    })
            })
        },
    );
    replace_env(environment, env);
    debug_assert!(added.is_ok(), "an empty environment declares no overloads");
}

/// Swaps the [`Env`] of a root context, returning the previous one.
fn replace_env(environment: &mut CelContext<'_, '_>, env: Arc<Env>) -> Arc<Env> {
    match environment {
        CelContext::Root { env: current, .. } => std::mem::replace(current, env),
        _ => unreachable!("functions are only registered on root contexts"),
    }
}

/// The cel environment an evaluation runs against.
///
/// A dict context is materialised afresh for each call, because a dict can
/// change between calls without telling us. A [`context::Context`] instead
/// hands out the environment it caches, shared through an `Arc` so a Python
/// callback may mutate the `Context` during evaluation without disturbing the
/// evaluation already in flight.
enum Root {
    Owned(CelContext<'static, 'static>),
    Shared(Arc<CelContext<'static, 'static>>),
}

impl Root {
    fn as_cel(&self) -> &CelContext<'static, 'static> {
        match self {
            Root::Owned(environment) => environment,
            Root::Shared(environment) => environment,
        }
    }
}

/// Everything an evaluation needs from the Python-side context: the cel
/// environment plus the lazy variable resolver, if one is registered.
///
/// The resolver is kept out of the root and bound per call in a child scope
/// (see [`run_program`]), which is what lets the root be cached and shared.
struct Environment {
    root: Root,
    resolver: Option<PyVariableResolver>,
}

/// Takes the shared borrow of a `Context` that an evaluation needs.
///
/// On a free-threaded interpreter another thread may be inside a mutator
/// (`add_variable`, `update`, ...) at this moment, holding the exclusive borrow.
/// A mutator holds it only for the duration of one call, so yield a few times
/// before giving up, which lets readers ride out a concurrent update. If it
/// still cannot be borrowed, report that rather than the misleading "must be a
/// Context or a dict" that a failed `extract` would otherwise fall through to.
fn borrow_context<'py>(
    bound: &Bound<'py, context::Context>,
) -> PyResult<PyRef<'py, context::Context>> {
    const ATTEMPTS: usize = 64;
    for _ in 0..ATTEMPTS {
        match bound.try_borrow() {
            Ok(context) => return Ok(context),
            Err(_) => std::thread::yield_now(),
        }
    }
    Err(PyRuntimeError::new_err(
        "Context is being modified by another thread (already mutably borrowed). \
         Finish building a Context before sharing it between threads, or guard \
         mutation with a lock.",
    ))
}

/// Turns the `evaluation_context` argument of `evaluate()`/`Program.execute()`
/// into an [`Environment`], so the two entry points behave identically.
fn prepare_environment(evaluation_context: Option<&Bound<'_, PyAny>>) -> PyResult<Environment> {
    let Some(evaluation_context) = evaluation_context else {
        return Ok(Environment {
            root: Root::Owned(new_environment()),
            resolver: None,
        });
    };
    let py = evaluation_context.py();

    if let Ok(bound_context) = evaluation_context.cast::<context::Context>() {
        // The borrow of the Python object ends when `py_context` drops at the end
        // of this block, before any Python callback can run, so a callback that
        // mutates the Context mid-evaluation does not hit a "borrowed" error.
        let py_context = borrow_context(bound_context)?;
        let resolver = py_context
            .resolver
            .as_ref()
            .map(|callback| PyVariableResolver {
                callback: callback.clone_ref(py),
            });
        Ok(Environment {
            root: Root::Shared(py_context.cel_context(py)),
            resolver,
        })
    } else if let Ok(py_dict) = evaluation_context.cast::<PyDict>() {
        // A dict mixes variables and functions; `Context::update` sorts them by
        // callability exactly as it does for a Python `Context`.
        let mut ctx = context::Context::new(None, None)?;
        ctx.update(py_dict)?;
        Ok(Environment {
            root: Root::Owned(ctx.build_cel_context(py)),
            resolver: None,
        })
    } else {
        Err(PyValueError::new_err(
            "evaluation_context must be a Context object or a dict",
        ))
    }
}

/// The bounds a caller puts on one evaluation.
///
/// cel polls its interrupt once per iteration of a macro, and only macros can make an
/// expression run for long, so this one hook enforces both bounds. The iteration limit
/// built into cel belongs to the environment, which every evaluation here shares.
struct Limits {
    timeout: Option<Duration>,
    max_iterations: Option<u64>,
}

impl Limits {
    fn new(timeout: Option<f64>, max_iterations: Option<u64>) -> PyResult<Self> {
        let timeout = timeout
            .map(|seconds| {
                Duration::try_from_secs_f64(seconds).map_err(|_| {
                    PyValueError::new_err(format!(
                        "timeout must be a non-negative, finite number of seconds, not {seconds}"
                    ))
                })
            })
            .transpose()?;
        Ok(Self {
            timeout,
            max_iterations,
        })
    }

    fn is_unlimited(&self) -> bool {
        self.timeout.is_none() && self.max_iterations.is_none()
    }

    /// Starts the clock.
    fn start(&self) -> RunningLimits {
        RunningLimits {
            // A deadline too far away to represent can't be reached.
            deadline: self.timeout.and_then(|t| Instant::now().checked_add(t)),
            max_iterations: self.max_iterations.unwrap_or(u64::MAX),
            iterations: AtomicU64::new(0),
        }
    }
}

struct RunningLimits {
    deadline: Option<Instant>,
    max_iterations: u64,
    /// Atomic only because `Interrupt` must be `Sync`; one thread evaluates.
    iterations: AtomicU64,
}

impl RunningLimits {
    fn out_of_iterations(&self) -> bool {
        self.iterations.load(Ordering::Relaxed) > self.max_iterations
    }
}

impl Interrupt for RunningLimits {
    fn is_interrupted(&self) -> bool {
        self.iterations.fetch_add(1, Ordering::Relaxed);
        self.out_of_iterations() || self.deadline.is_some_and(|at| Instant::now() >= at)
    }
}

/// Executes `program` against `environment`, mapping interpreter panics and
/// execution errors to Python exceptions.
///
/// A registered resolver, and any limits, are attached to a child scope of the root
/// rather than to the root itself. Lookups in the child consult the resolver first and then
/// fall through to the parent's variables, which is the same order the resolver
/// had when it lived on the root, and the root stays untouched and reusable.
fn run_program(
    program: &Program,
    src: &str,
    environment: &Environment,
    limits: &Limits,
) -> PyResult<Value> {
    let root = environment.root.as_cel();
    let running = limits.start();
    let scoped;
    let ctx: &CelContext<'_, '_> = if environment.resolver.is_none() && limits.is_unlimited() {
        root
    } else {
        let mut scope = root.new_inner_scope();
        if let Some(resolver) = &environment.resolver {
            scope.set_variable_resolver(resolver);
        }
        if !limits.is_unlimited() {
            scope.set_interrupt(&running);
        }
        scoped = scope;
        &scoped
    };

    // AssertUnwindSafe is needed because the environment contains function closures.
    let result = panic::catch_unwind(AssertUnwindSafe(|| program.execute(ctx))).map_err(|_| {
        warn!("CEL execution panic for expression: '{}'", src);
        PyValueError::new_err(format!(
            "Failed to execute expression '{src}': Internal evaluation error"
        ))
    })?;

    result.map_err(|error| match (&error, limits) {
        (
            ExecutionError::Interrupted,
            Limits {
                max_iterations: Some(limit),
                ..
            },
        ) if running.out_of_iterations() => PyRuntimeError::new_err(format!(
            "Evaluation stopped: it needs more than max_iterations={limit} macro iterations."
        )),
        (
            ExecutionError::Interrupted,
            Limits {
                timeout: Some(timeout),
                ..
            },
        ) => PyTimeoutError::new_err(format!(
            "Evaluation stopped: it took longer than timeout={} seconds.",
            timeout.as_secs_f64()
        )),
        _ => map_execution_error_to_python(&error),
    })
}

/// Human-readable CEL type name for a value (e.g. `int`, `uint`, `string`).
///
/// Used to build type-focused error messages. `Value::type_of()` returns a
/// `ValueType` whose `Display` impl already yields the canonical CEL type name.
fn cel_type_name(value: &Value) -> String {
    value.type_of().to_string()
}

/// A concise, user-facing rendering of a value for error messages.
///
/// Scalars render as their bare value (`5`, `hello`) rather than leaking the
/// internal `Debug` wrapper (`Int(5)`, `String("hello")`); anything else falls
/// back to `Debug`.
fn cel_value_display(value: &Value) -> String {
    match value {
        Value::Int(i) => i.to_string(),
        Value::UInt(u) => u.to_string(),
        Value::Float(f) => f.to_string(),
        Value::Bool(b) => b.to_string(),
        Value::String(s) => s.as_ref().clone(),
        Value::Null => "null".to_string(),
        other => format!("{other:?}"),
    }
}

/// Maps CEL execution errors to the most appropriate Python exception type with
/// an actionable message.
///
/// The goal is that CEL runtime failures surface as the Python exception a
/// developer would expect (`ZeroDivisionError` for `1/0`, `KeyError` for a
/// missing map key, `OverflowError` for integer overflow, and so on) rather
/// than a single opaque error type.
fn map_execution_error_to_python(error: &ExecutionError) -> PyErr {
    match error {
        ExecutionError::UndeclaredReference(name) => {
            PyRuntimeError::new_err(format!(
                "Undefined variable or function: '{name}'. Check that the variable is defined in the context or that the function name is spelled correctly."
            ))
        },
        ExecutionError::UnsupportedBinaryOperator(op, left, right) => {
            let left_type = cel_type_name(left);
            let right_type = cel_type_name(right);
            let symbol = match *op {
                "add" => "+",
                "sub" => "-",
                "mul" => "*",
                "div" => "/",
                "rem" => "%",
                other => other,
            };
            if (left_type == "int" && right_type == "uint")
                || (left_type == "uint" && right_type == "int")
            {
                PyTypeError::new_err(format!(
                    "Cannot mix signed and unsigned integers: {left_type} {symbol} {right_type}. \
                     Convert explicitly with int(value) or uint(value)."
                ))
            } else {
                PyTypeError::new_err(format!(
                    "Unsupported operation: {left_type} {symbol} {right_type}. CEL does not coerce \
                     between types — both operands must be the same type. Convert explicitly with \
                     int(x), uint(x), double(x) or string(x) as appropriate."
                ))
            }
        },
        ExecutionError::UnsupportedIndex(container, index) => {
            PyTypeError::new_err(format!(
                "Cannot index a {} value with a {} key.",
                cel_type_name(container),
                cel_type_name(index)
            ))
        },
        ExecutionError::ValuesNotComparable(left, right) => {
            PyTypeError::new_err(format!(
                "Values of type {} and {} cannot be compared.",
                cel_type_name(left),
                cel_type_name(right)
            ))
        },
        ExecutionError::UnexpectedType { got, want } => {
            PyTypeError::new_err(format!("Unexpected type: got '{got}', want '{want}'."))
        },
        ExecutionError::UnsupportedKeyType(value) => {
            PyTypeError::new_err(format!(
                "Value of type {} cannot be used as a map key. Keys must be int, uint, bool or string.",
                cel_type_name(value)
            ))
        },
        ExecutionError::InvalidArgumentCount { expected, actual } => {
            PyTypeError::new_err(format!(
                "Invalid number of arguments: expected {expected}, got {actual}."
            ))
        },
        ExecutionError::NotSupportedAsMethod { method, target } => {
            PyTypeError::new_err(format!(
                "Method '{method}' is not supported on a {} value.",
                cel_type_name(target)
            ))
        },
        ExecutionError::UnsupportedTargetType { target } => {
            PyTypeError::new_err(format!(
                "Unsupported target type: {} cannot be used here.",
                cel_type_name(target)
            ))
        },
        ExecutionError::MissingArgumentOrTarget => {
            PyTypeError::new_err(
                "A function was called without a required argument or method target.",
            )
        },
        // cel-rust reports out-of-range int()/uint() conversions as a FunctionError with
        // these exact messages. Match narrowly so a user callback whose own error text
        // happens to end in "overflow" still surfaces as RuntimeError.
        ExecutionError::FunctionError { function, message }
            if (function == "int" && message == "integer overflow")
                || (function == "uint" && message == "unsigned integer overflow") =>
        {
            PyOverflowError::new_err(format!(
                "Function '{function}' error: {message}. The value is outside the range of the target type."
            ))
        },
        ExecutionError::FunctionError { function, message } => {
            PyRuntimeError::new_err(format!(
                "Function '{function}' error: {message}. Check function arguments and their types."
            ))
        },
        ExecutionError::NoSuchOverload(details) => {
            PyTypeError::new_err(format!(
                "No such overload: {details}. \
                 CEL does not coerce between types, so common causes are mixing int with uint or \
                 double (1 + 2u, 1 + 2.5), indexing into a string, or calling a function with the \
                 wrong argument types. Convert explicitly with int(x), uint(x), double(x) or \
                 string(x), or check the CEL specification."
            ))
        },
        ExecutionError::Overflow("negate", operand, _) => {
            PyOverflowError::new_err(format!(
                "Arithmetic overflow when negating {}.",
                cel_value_display(operand)
            ))
        },
        ExecutionError::Overflow(op, left, right) => {
            PyOverflowError::new_err(format!(
                "Arithmetic overflow in '{op}' on {} and {}.",
                cel_value_display(left),
                cel_value_display(right)
            ))
        },
        ExecutionError::DivisionByZero(_) => {
            PyZeroDivisionError::new_err("division by zero in CEL expression")
        },
        ExecutionError::RemainderByZero(_) => {
            PyZeroDivisionError::new_err("modulo by zero in CEL expression")
        },
        ExecutionError::IndexOutOfBounds(value) => {
            PyIndexError::new_err(format!("index out of bounds: {}", cel_value_display(value)))
        },
        ExecutionError::NoSuchKey(name) => {
            PyKeyError::new_err(name.to_string())
        },
        ExecutionError::InternalError(message) => {
            PyRuntimeError::new_err(format!("Internal CEL error: {message}"))
        },
        // `ExecutionError` is `#[non_exhaustive]`; keep a helpful catch-all for any
        // variant added upstream that we do not yet map explicitly.
        _ => PyValueError::new_err(format!(
            "CEL execution error: {error}. This may indicate an unsupported operation or invalid expression."
        )),
    }
}

/// We can't implement TryIntoValue for PyAny, so we implement for our wrapper RustyPyType
impl TryIntoValue for RustyPyType<'_> {
    type Error = CelError;

    fn try_into_value(self) -> Result<Value, Self::Error> {
        self.convert(0)
    }
}

impl RustyPyType<'_> {
    /// Converts the wrapped object, which sits inside `depth` containers.
    fn convert(self, depth: usize) -> Result<Value, CelError> {
        if depth > MAX_CONVERSION_DEPTH {
            return Err(CelError::NestingTooDeep);
        }
        let val = match self {
            RustyPyType(pyobject) => {
                if let Ok(py_optional) = pyobject.extract::<PyRef<PyOptionalValue>>() {
                    let value = py_optional.to_cel_value();
                    // The contents were converted earlier, with their own depth
                    // count, so measure them against what is left at this level.
                    match nesting_depth(&value, MAX_CONVERSION_DEPTH - depth, &mut HashMap::new()) {
                        Some(_) => Ok(value),
                        None => Err(CelError::NestingTooDeep),
                    }
                } else if pyobject.is_none() {
                    Ok(Value::Null)
                } else if let Ok(value) = pyobject.extract::<bool>() {
                    Ok(Value::Bool(value))
                } else if let Ok(value) = pyobject.extract::<i64>() {
                    Ok(Value::Int(value))
                } else if let Ok(value) = pyobject.extract::<u64>() {
                    Ok(Value::UInt(value))
                } else if let Ok(value) = pyobject.extract::<f64>() {
                    Ok(Value::Float(value))
                } else if let Ok(value) = pyobject.extract::<DateTime<chrono::FixedOffset>>() {
                    Ok(Value::Timestamp(value))
                } else if let Ok(value) = pyobject.extract::<chrono::NaiveDateTime>() {
                    // Handle naive datetime - assuming the naive datetime is in local time
                    let local_timezone = chrono::Local;
                    if let Some(datetime_local) =
                        local_timezone.from_local_datetime(&value).single()
                    {
                        let datetime_fixed: DateTime<chrono::FixedOffset> =
                            datetime_local.with_timezone(&datetime_local.offset().fix());
                        Ok(Value::Timestamp(datetime_fixed))
                    } else {
                        // Ambiguous or invalid local datetime
                        Err(CelError::ConversionError(
                            "Ambiguous or invalid local datetime".to_string(),
                        ))
                    }
                } else if let Ok(value) = pyobject.extract::<ChronoDuration>() {
                    Ok(Value::Duration(value))
                } else if let Ok(value) = pyobject.extract::<String>() {
                    Ok(Value::String(value.into()))
                } else if let Ok(value) = pyobject.cast::<PyList>() {
                    let list = value
                        .iter()
                        .map(|item| RustyPyType(&item).convert(depth + 1))
                        .collect::<Result<Vec<Value>, CelError>>();
                    list.map(|v| Value::List(Arc::new(v)))
                } else if let Ok(value) = pyobject.cast::<PyTuple>() {
                    let list = value
                        .iter()
                        .map(|item| RustyPyType(&item).convert(depth + 1))
                        .collect::<Result<Vec<Value>, CelError>>();
                    list.map(|v| Value::List(Arc::new(v)))
                } else if let Ok(value) = pyobject.cast::<PyDict>() {
                    let py = pyobject.py();
                    let is_exact_dict =
                        pyobject.get_type().as_type_ptr() == PyDict::type_object(py).as_type_ptr();

                    if is_exact_dict {
                        let mut map: HashMap<Key, Value> = HashMap::new();
                        for (key, value) in value.into_iter() {
                            let key = Self::key_from_py(&key)?;
                            let dict_value = RustyPyType(&value)
                                .convert(depth + 1)
                                .map_err(|e| e.within("Failed to convert PyDict value to Value"))?;
                            map.insert(key, dict_value);
                        }
                        Ok(Value::Map(map.into()))
                    } else {
                        let mapping = pyobject.cast::<PyMapping>().map_err(|e| {
                            CelError::ConversionError(format!(
                                "Failed to cast dict subclass to mapping: {e}"
                            ))
                        })?;
                        Self::mapping_to_value(mapping, depth)
                    }
                } else if let Ok(mapping) = pyobject.cast::<PyMapping>() {
                    Self::mapping_to_value(mapping, depth)
                } else if let Ok(value) = pyobject.extract::<Vec<u8>>() {
                    Ok(Value::Bytes(value.into()))
                } else {
                    let type_name = pyobject
                        .get_type()
                        .name()
                        .map(|ps| ps.to_string())
                        .unwrap_or("<unknown>".into());
                    Err(CelError::ConversionError(format!(
                        "Failed to convert Python object of type {type_name} to Value"
                    )))
                }
            }
        };
        val
    }
}

/// How many levels of containers and optionals `value` nests, or `None` if that
/// is more than `limit`.
///
/// Recurses at most `limit` deep itself, however deep `value` is. `measured`
/// remembers containers by address, so contents that are shared between several
/// parents are walked once rather than once per path to them.
fn nesting_depth(
    value: &Value,
    limit: usize,
    measured: &mut HashMap<*const (), usize>,
) -> Option<usize> {
    let address = match value {
        Value::List(items) => Arc::as_ptr(items).cast::<()>(),
        Value::Map(map) => Arc::as_ptr(&map.map).cast::<()>(),
        Value::Opaque(opaque) => Arc::as_ptr(opaque).cast::<()>(),
        _ => return Some(0),
    };
    if let Some(&depth) = measured.get(&address) {
        return (depth <= limit).then_some(depth);
    }

    let mut depth = 0;
    let mut visit = |child: &Value| -> Option<()> {
        let below = nesting_depth(child, limit.checked_sub(1)?, measured)?;
        depth = depth.max(below + 1);
        Some(())
    };
    match value {
        Value::List(items) => items.iter().try_for_each(&mut visit)?,
        Value::Map(map) => map.map.values().try_for_each(&mut visit)?,
        Value::Opaque(opaque) => opaque
            .downcast_ref::<OptionalValue>()
            .and_then(|optional| optional.value())
            .map_or(Some(()), &mut visit)?,
        _ => {}
    }
    measured.insert(address, depth);
    Some(depth)
}

/// Evaluate a Common Expression Language (CEL) expression.
///
/// This is the main entry point for the CEL library. It parses, compiles, and
/// evaluates a CEL expression within an optional context, returning the result
/// as a native Python type.
///
/// CEL expressions support a wide range of operations including arithmetic,
/// logical operations, string manipulation, list/map operations, and custom
/// function calls. For detailed language reference, see the CEL specification
/// documentation.
///
/// Args:
///     src (str): The CEL expression to evaluate. Must be a valid CEL expression
///         according to the CEL language specification.
///     evaluation_context (Optional[Union[cel.Context, dict]]): An optional
///         context for the evaluation. This can be either:
///         - A `cel.Context` object (recommended for reusable contexts)
///         - A standard Python dictionary containing variables and functions
///         - None (for expressions that don't require external variables)
///     timeout (Optional[float]): Longest time to evaluate for, in seconds. It is
///         checked before each iteration of a macro such as `map` or `all`, so it does
///         not interrupt parsing or a Python function.
///     max_iterations (Optional[int]): Most macro iterations to run, counted over the
///         whole expression, nested macros included.
///
/// Returns:
///     Union[bool, int, float, str, list, dict, datetime.datetime, bytes, None]:
///         The result of the expression, automatically converted to the appropriate
///         Python type. Common return types include:
///         - bool: For logical expressions (e.g., "1 < 2")
///         - int/float: For arithmetic expressions
///         - str: For string operations
///         - list: For list expressions and operations
///         - dict: For map/object expressions
///         - datetime.datetime: For timestamp operations
///         - bytes: For byte array operations
///         - None: For null values
///
/// Raises:
///     TimeoutError: If `timeout` seconds pass before the evaluation finishes
///     RuntimeError: If the evaluation needs more than `max_iterations`
///     ValueError: If the expression has a syntax error, fails to parse, or
///         is malformed. This includes issues such as:
///         - Unclosed quotes or parentheses
///         - Invalid CEL syntax
///         - Empty expressions
///     TypeError: If an operation is attempted on incompatible types, such as:
///         - Adding incompatible types (e.g., string + int without conversion)
///         - Mixing signed and unsigned integers in arithmetic
///         - Using unsupported operators between specific types
///     RuntimeError: For evaluation errors that occur during execution:
///         - Referencing undefined variables or functions
///         - Errors from custom Python functions
///         - Internal evaluation failures
///
/// Performance Notes:
///     - For multiple evaluations with the same context, use a `cel.Context`
///       object for better performance and memory efficiency.
///     - Complex expressions are compiled once and can be cached internally.
///
/// Examples:
///     Basic arithmetic and logical operations:
///
///     >>> from cel import evaluate
///     >>> evaluate("1 + 2 * 3")
///     7
///     >>> evaluate("'Hello' + ' ' + 'World'")
///     'Hello World'
///     >>> evaluate("[1, 2, 3].size() > 2")
///     True
///
///     Using variables from a dictionary context:
///
///     >>> user_data = {"name": "Alice", "age": 30, "roles": ["admin", "user"]}
///     >>> evaluate("name + ' is ' + string(age) + ' years old'", user_data)
///     'Alice is 30 years old'
///     >>> evaluate("'admin' in roles", user_data)
///     True
///
///     Working with nested data structures:
///
///     >>> context = {
///     ...     "user": {"profile": {"name": "Bob", "verified": True}},
///     ...     "settings": {"theme": "dark", "notifications": False}
///     ... }
///     >>> evaluate("user.profile.verified && settings.theme == 'dark'", context)
///     True
///
///     Using custom Python functions:
///
///     >>> def calculate_discount(price, percentage):
///     ...     return price * (1 - percentage / 100)
///     >>> context = {
///     ...     "price": 100.0,
///     ...     "discount_rate": 15,
///     ...     "calculate_discount": calculate_discount
///     ... }
///     >>> evaluate("calculate_discount(price, discount_rate)", context)
///     85.0
///
///     Error handling example:
///
///     >>> try:
///     ...     evaluate("undefined_variable + 5")
///     ... except RuntimeError as e:
///     ...     print(f"Error: {e}")
///     Error: Undefined variable or function: 'undefined_variable'...
///
///     Using Context object for reusable evaluations:
///
///     >>> from cel import Context
///     >>> context = Context(
///     ...     variables={"base_url": "https://api.example.com"},
///     ...     functions={"len": len}
///     ... )
///     >>> evaluate("base_url + '/users'", context)
///     'https://api.example.com/users'
///     >>> evaluate("len('hello world')", context)
///     11
///
///     Type safety and error handling:
///
///     >>> # Strict CEL mode enforces type compatibility
///     >>> evaluate("1.0 + 2.5")  # Same type - works
///     3.5
///     >>> try:
///     ...     evaluate("1 + 2.5")  # Mixed types - fails
///     ... except TypeError as e:
///     ...     print("Type error:", e)
///     Type error: Unsupported addition operation: Int + Double...
///
///     >>> # Use explicit conversion for mixed arithmetic
///     >>> evaluate("double(1) + 2.5")
///     3.5
///
/// See Also:
///     - cel.Context: For managing reusable evaluation contexts
///     - CEL Language Guide: For comprehensive language documentation
///     - Python API Reference: For detailed API documentation
#[pyfunction(signature = (src, evaluation_context=None, *, timeout=None, max_iterations=None))]
fn evaluate(
    py: Python<'_>,
    src: String,
    evaluation_context: Option<&Bound<'_, PyAny>>,
    timeout: Option<f64>,
    max_iterations: Option<u64>,
) -> PyResult<RustyCelType> {
    let limits = Limits::new(timeout, max_iterations)?;
    // Validate the context before parsing so a bad context and a bad expression
    // report in the same order they always have.
    let environment = prepare_environment(evaluation_context)?;
    let program = compile_program(py, &src)?;
    run_program(&program, &src, &environment, &limits).map(RustyCelType)
}

/// Internal helper to execute a pre-compiled program with the given context.
/// Used by `PyProgram.execute()`.
fn execute_compiled_program(
    program: &Program,
    src: &str,
    evaluation_context: Option<&Bound<'_, PyAny>>,
    limits: Limits,
) -> PyResult<Py<PyAny>> {
    let environment = prepare_environment(evaluation_context)?;
    let value = run_program(program, src, &environment, &limits)?;
    Python::attach(|py| {
        RustyCelType(value)
            .into_pyobject(py)
            .map(|obj| obj.unbind())
    })
}

// `gil_used = false` has been PyO3's default since 0.28; spelling it out records the
// decision. Every pyclass here is `Send + Sync` (PyO3 asserts that at compile time),
// the shared standard-library `Env` is immutable behind a `LazyLock`, and the
// `Context` environment cache sits behind a `Mutex`, so a free-threaded interpreter
// may load this module without re-enabling the GIL. CI runs the test suite on
// `python3.14t` with `PYTHON_GIL=0` to keep that true.
#[pymodule(gil_used = false)]
fn cel(_py: Python<'_>, m: &Bound<'_, PyModule>) -> PyResult<()> {
    // The module can be initialised more than once in one process (a
    // sub-interpreter, for instance). `init()` panics when a logger is already
    // installed; a second installation failing is harmless, so tolerate it.
    let _ = pyo3_log::try_init();

    m.add_function(wrap_pyfunction!(evaluate, m)?)?;
    m.add_function(wrap_pyfunction!(compile, m)?)?;
    m.add_class::<context::Context>()?;
    m.add_class::<PyProgram>()?;
    m.add_class::<PyOptionalValue>()?;
    Ok(())
}
