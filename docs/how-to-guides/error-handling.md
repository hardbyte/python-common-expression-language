# Error Handling

CEL evaluation surfaces failures as Python exceptions. This guide covers the exception types you'll encounter and a canonical pattern for safely evaluating untrusted expressions.

## Exception types

| Exception           | When it's raised                                                              |
|---------------------|-------------------------------------------------------------------------------|
| `ValueError`        | Parse / compile errors, including malformed syntax and empty expressions. Also a value CEL can't represent, and a map literal that repeats a key. |
| `RuntimeError`      | Undefined variables, undefined functions, custom-function failures, and arguments a built-in can't convert, as in `int("abc")`. |
| `TypeError`         | Type mismatches — incompatible operands, no matching overload, etc.           |
| `KeyError`          | A field or map key that does not exist.                                       |
| `IndexError`        | A list index out of range.                                                    |
| `OverflowError`     | Integer arithmetic outside 64 bits.                                           |
| `ZeroDivisionError` | Integer division or modulo by zero.                                           |
| `TimeoutError`      | The evaluation reached its [`timeout`](#untrusted-expressions).               |

`KeyError` and `IndexError` are both `LookupError`, and `OverflowError` and
`ZeroDivisionError` are both `ArithmeticError`.

### `ValueError` — parse and compile errors

```python
from cel import evaluate

try:
    evaluate("1 + + 2")
except ValueError as e:
    assert "Failed to parse expression" in str(e)

try:
    evaluate("")
except ValueError as e:
    assert "Failed to parse expression" in str(e)
```

Malformed input (unclosed quotes, mixed quote types, invalid syntax) raises `ValueError`. So does an expression nested too deeply, see [Untrusted expressions](#untrusted-expressions).

### `RuntimeError` — variable and function errors

```python
try:
    evaluate("undefined_var", {})
except RuntimeError as e:
    assert "Undefined variable or function" in str(e)

try:
    evaluate("missing_func()", {})
except RuntimeError as e:
    assert "Undefined variable or function" in str(e)
```

### `TypeError` — incompatible operand types

```python
try:
    evaluate("1 + 2u")  # mixed signed/unsigned int
except TypeError as e:
    assert "signed and unsigned" in str(e)

try:
    evaluate('"hello" && true')  # non-bool in a logical op
except TypeError as e:
    # The message names the operator and the types it was given
    assert "No such overload" in str(e)
    assert "(string, bool)" in str(e)
```

CEL has no implicit numeric coercion: `int + double`, `int + uint`, and similar combinations all raise `TypeError`. Use `int(x)`, `uint(x)`, or `double(x)` to convert explicitly.

### `KeyError`, `IndexError` and arithmetic errors

```python
import pytest
from cel import evaluate

with pytest.raises(KeyError):
    evaluate("user.age", {"user": {}})

with pytest.raises(IndexError):
    evaluate("[1, 2][5]")

with pytest.raises(OverflowError):
    evaluate("9223372036854775807 + 1")

with pytest.raises(ZeroDivisionError):
    evaluate("1 / 0")
```

## Safe evaluation wrapper

For untrusted input, wrap evaluation with a single handler that converts all CEL exceptions to a sentinel value:

```python
from cel import evaluate
from typing import Any, Optional, Dict
import logging

log = logging.getLogger(__name__)

CEL_ERRORS = (
    ValueError, RuntimeError, TypeError, LookupError, ArithmeticError, TimeoutError,
)


def safe_evaluate(
    expression: str,
    context: Optional[Dict[str, Any]] = None,
) -> Optional[Any]:
    """Evaluate a CEL expression, returning None on any failure."""
    try:
        return evaluate(expression, context, timeout=1.0)
    except CEL_ERRORS as e:
        log.warning("CEL evaluation failed: %s (expr=%r)", e, expression)
        return None


# Examples
assert safe_evaluate("user.age >= 18", {"user": {"age": 25}}) is True
assert safe_evaluate("1 + + 2") is None             # parse error
assert safe_evaluate("missing", {}) is None         # undefined variable
assert safe_evaluate("1 + 'oops'") is None          # type error
assert safe_evaluate("user.age", {"user": {}}) is None  # missing field
```

## Untrusted expressions

An expression may nest at most 96 levels deep. Brackets count, and so does each operator in a chain such as `a + b + c`, `a.b.c` or `a[0][1]`. Chains of `&&` and `||`, and the number of items in a list or map, are not limited. Past the limit, parsing raises `ValueError`:

```python
import pytest
from cel import evaluate

with pytest.raises(ValueError, match="Recursion limit"):
    evaluate(" + ".join(["1"] * 200))
```

Nested macros multiply, so `list.all(x, list.all(y, ...))` can keep a CPU busy for
hours from a few hundred characters. By default nothing stops it, and evaluation holds
the GIL. `evaluate()` and `Program.execute()` take two limits:

- `timeout`, in seconds, raises `TimeoutError`
- `max_iterations` counts the iterations of every macro in the expression, nested ones
  included, and raises `RuntimeError`. The same input always gives the same outcome,
  whatever the speed of the machine

```python
numbers = {"n": list(range(1000))}
slow = "n.all(a, n.all(b, n.all(c, a + b + c >= 0)))"

with pytest.raises(TimeoutError):
    evaluate(slow, numbers, timeout=0.05)

with pytest.raises(RuntimeError, match="max_iterations"):
    evaluate(slow, numbers, max_iterations=10_000)
```

`TimeoutError` is not a subclass of `RuntimeError`, so catch it as well. Both limits are
checked before each macro iteration. They do not interrupt parsing, a Python function
you registered, or a single operation on a large value, and they do not limit memory.

For expressions you don't trust:

- set `timeout` or `max_iterations`
- reject long expressions before parsing them
- keep the default thread stack size, or at least 1 MiB
- evaluate in a separate process that you can kill, if you need a hard limit on time or
  memory

## Defensive expression patterns

Within the expression itself, use `has()` and ternaries to short-circuit around missing fields rather than relying on exception handling:

```python
# Safe field access using has()
expr = '''
    has(user.profile) && has(user.profile.email)
        ? user.profile.email
        : "no-email"
'''
result = evaluate(expr, {"user": {"profile": {"email": "alice@example.com"}}})
assert result == "alice@example.com"

# Default values for optional fields
result = evaluate(
    'has(config.timeout) ? config.timeout : 30',
    {"config": {}},
)
assert result == 30

# The same with an optional value, which also covers missing parents
result = evaluate(
    'config.?http.?timeout.orValue(30)',
    {"config": {}},
)
assert result == 30
```

## Pre-compilation for performance

If you're evaluating the same expression many times, compile once and reuse the program. Parse errors surface at `compile()` time; runtime errors at `execute()` time, which lets you handle the two failure modes separately:

```python
from cel import compile

program = compile("user.age >= 18")

# Then on each call:
try:
    allowed = program.execute({"user": {"age": 25}})
except CEL_ERRORS as e:
    log.warning("Policy evaluation failed: %s", e)
    allowed = False

assert allowed is True
```

## Testing error scenarios

When testing code that evaluates CEL expressions, assert on the exception type — not the exact message, which can drift with cel-rust releases:

```python
import pytest
from cel import evaluate

def test_invalid_syntax():
    with pytest.raises(ValueError):
        evaluate("1 + + 2")

def test_undefined_variable():
    with pytest.raises(RuntimeError):
        evaluate("missing_var", {})

def test_type_mismatch():
    with pytest.raises(TypeError):
        evaluate("1 + 2u")
```

## Best practices

- **Catch by type, not message.** Exception classes are part of the public API; message text is not.
- **Use `has()` for optional fields** rather than catching exceptions from inside an expression.
- **Pre-compile hot-path expressions** with `compile()` so parse errors surface once, at startup.
- **Log the failing expression** when you catch an evaluation error — the expression text is usually the most useful debugging info.
- **Don't sandbox by exception handling alone** if the expression source is untrusted; also limit input size, expression depth, and execution time.
