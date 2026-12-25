# Extended Standard Library

These are always available, with no setup:

- the macros `has`, `all`, `exists`, `exists_one`, `map` and `filter`, and the
  two-variable forms of `all`, `exists` and `existsOne`, with `transformList`,
  `transformMap` and `transformMapEntry`
- `cel.bind()`
- the conversions `int`, `uint`, `double`, `bool`, `string`, `bytes`, `timestamp`,
  `duration`, `type` and `dyn`
- `size`, the string functions `contains`, `startsWith`, `endsWith` and `matches`, and
  the timestamp and duration accessors such as `getFullYear`
- optional values: `optional.of`, `optional.none`, `optional.ofNonZeroValue`, and the
  `.?` and `[?...]` syntax

They are described in
[CEL Language Basics](../tutorials/cel-language-basics.md#built-in-functions).

`cel.stdlib` adds more functions, grouped into libraries that mirror
[cel-go](https://github.com/google/cel-go)'s extension libraries. They are
**opt-in**: `evaluate()` and `compile()` don't know them until you register them.

## Enabling the extensions

Register the functions on a [`Context`](python-api.md#context) and pass that context to
`evaluate()` (or `Program.execute()`):

```python
import cel
from cel.stdlib import add_stdlib_to_context

ctx = cel.Context()
add_stdlib_to_context(ctx)

assert cel.evaluate('"Hello World".lowerAscii()', ctx) == "hello world"
assert cel.evaluate("math.greatest([3, 1, 2])", ctx) == 3
```

To register only some libraries, pass their names:

```python
import cel
from cel.stdlib import add_stdlib_to_context

ctx = cel.Context()
add_stdlib_to_context(ctx, extensions=["math", "lists"])

assert cel.evaluate("[1, 1, 2, 3].distinct()", ctx) == [1, 2, 3]
```

The `cel` command-line tool enables every extension automatically.

## Calling convention

Because CEL treats `x.f(a)` as sugar for `f(x, a)`, every function below can be
called either as a method or as a free function. Namespaced functions such as
`math.greatest` use their dotted name.

```python
import cel
from cel.stdlib import add_stdlib_to_context

ctx = cel.Context()
add_stdlib_to_context(ctx)

# Method and free-function forms are equivalent.
assert cel.evaluate('"hello".charAt(0)', ctx) == "h"
assert cel.evaluate('charAt("hello", 0)', ctx) == "h"
```

## Native and Python functions

Most of these functions run in Rust, from the `cel` crate, without calling Python. They
keep the difference between `int` and `uint`, and the nanoseconds of a duration:

```python
import cel
from cel.stdlib import add_stdlib_to_context

ctx = cel.Context()
add_stdlib_to_context(ctx)

assert cel.evaluate("type(math.abs(5u)) == uint", ctx) is True
assert cel.evaluate("[2u, 1u].sort()[0] + 1u", ctx) == 2
```

A Python version runs instead in two cases:

- For `sum`, `first`, `last`, and `contains` on lists and maps, which the crate does not
  have.
- When the crate has no version for the types of the arguments, as in
  `[2.5, 1].sort()`, `max("a", "b")` or `math.floor(3)`.

In Python a `uint` becomes an `int`, and a duration is a `datetime.timedelta`, which holds
microseconds.

`add_function()` replaces a function of the same name, native or not, if you call it
after `add_stdlib_to_context()`.

## Libraries

### core

`min`, `max`, `sum`, and `bool`, which is also built in.

```python
import cel
from cel.stdlib import add_stdlib_to_context

ctx = cel.Context()
add_stdlib_to_context(ctx)

assert cel.evaluate('bool("true")', ctx) is True
assert cel.evaluate("min(3, 1, 2)", ctx) == 1
assert cel.evaluate("max([4, 9, 2])", ctx) == 9
assert cel.evaluate("sum([1, 2, 3])", ctx) == 6
```

`min`, `max` and `sum` accept either several arguments or a single list, so they
compose with `map()` in the method position:

```python
import cel
from cel.stdlib import add_stdlib_to_context

ctx = cel.Context()
add_stdlib_to_context(ctx)

ctx.update({"items": [{"weight": 0.5}, {"weight": 0.25}, {"weight": 0.25}]})
assert cel.evaluate("items.map(i, i.weight).sum() == 1.0", ctx) is True
assert cel.evaluate('sum([duration("1h"), duration("30m")]) == duration("90m")', ctx) is True
```

!!! note "Aggregations are extensions, not spec functions"
    CEL has no aggregation functions of its own, and cel-go provides only
    `math.greatest`/`math.least`. `min`, `max` and `sum` here follow Kubernetes' CEL list
    library: `sum` covers `int`, `uint`, `double` and `duration`, and `min`/`max`
    work on any comparable type. `sum` of an empty list is `0`; booleans are
    rejected instead of counting as `1`/`0`, and numbers cannot be mixed with
    durations.

!!! warning "`sum` turns `uint` into `int`"
    `sum` runs in Python, which has one integer type, so `sum([1u, 2u])` is an `int`
    and `sum([1u, 2u]) + 1u` raises `TypeError`. Convert the result with
    `uint(sum(...))`. See [Native and Python functions](#native-and-python-functions).

!!! warning "No `fold` or `reduce`"
    General folds cannot be expressed as CEL functions: a function receives its
    arguments already evaluated, whereas a fold needs the accumulator expression
    left unevaluated and re-bound for each element. That takes a macro, and this
    package has no way to register macros from Python.
    Most folds in practice are a `map()` plus `sum`/`min`/`max`, as above.

!!! note "`dyn()` and `type()` are native"
    Neither needs `cel.stdlib`. `type()` returns a first-class
    CEL type value: `type(x) == int`, `type(1u) == uint` and
    `type(null) == null_type` all work inside an expression. When a type value is
    returned to Python it arrives as the type's name, e.g. `"int"` or `"uint"`.

### strings

`charAt`, `indexOf`, `lastIndexOf`, `substring`, `replace`, `split`, `join`,
`lowerAscii`, `upperAscii`, `trim`, `reverse`, `strings.quote`.

```python
import cel
from cel.stdlib import add_stdlib_to_context

ctx = cel.Context()
add_stdlib_to_context(ctx)

assert cel.evaluate('"hello world".indexOf("o")', ctx) == 4
assert cel.evaluate('"a,b,c".split(",")', ctx) == ["a", "b", "c"]
assert cel.evaluate('["a", "b", "c"].join("-")', ctx) == "a-b-c"
assert cel.evaluate('"  padded  ".trim()', ctx) == "padded"
assert cel.evaluate('"abc".reverse()', ctx) == "cba"
```

### math

`math.greatest`, `math.least`, `math.abs`, `math.sign`, `math.ceil`,
`math.floor`, `math.round`, `math.trunc`, `math.isNaN`, `math.isInf`,
`math.isFinite`, `math.sqrt`, and the bit operations `math.bitOr`,
`math.bitAnd`, `math.bitXor`, `math.bitNot`, `math.bitShiftLeft`,
`math.bitShiftRight`.

```python
import cel
from cel.stdlib import add_stdlib_to_context

ctx = cel.Context()
add_stdlib_to_context(ctx)

assert cel.evaluate("math.abs(-7)", ctx) == 7
assert cel.evaluate("math.round(2.5)", ctx) == 3.0  # half away from zero
assert cel.evaluate("math.sqrt(16.0)", ctx) == 4.0
assert cel.evaluate("math.bitOr(5, 2)", ctx) == 7
```

### sets

`sets.contains`, `sets.equivalent`, `sets.intersects`.

```python
import cel
from cel.stdlib import add_stdlib_to_context

ctx = cel.Context()
add_stdlib_to_context(ctx)

assert cel.evaluate("sets.contains([1, 2, 3], [1, 2])", ctx) is True
assert cel.evaluate("sets.equivalent([1, 2], [2, 1])", ctx) is True
assert cel.evaluate("sets.intersects([1, 2], [2, 3])", ctx) is True
```

### encoders

`base64.encode`, `base64.decode`.

```python
import cel
from cel.stdlib import add_stdlib_to_context

ctx = cel.Context()
add_stdlib_to_context(ctx)

assert cel.evaluate('base64.encode(b"hello")', ctx) == "aGVsbG8="
assert cel.evaluate('base64.decode("aGVsbG8=")', ctx) == b"hello"
```

### lists

`contains`, `distinct`, `flatten`, `slice`, `sort`, `reverse`, `first`, `last`,
`lists.range`.

```python
import cel
from cel.stdlib import add_stdlib_to_context

ctx = cel.Context()
add_stdlib_to_context(ctx)

assert cel.evaluate("[1, 2, 3].contains(2)", ctx) is True
assert cel.evaluate("[1, 1, 2, 3].distinct()", ctx) == [1, 2, 3]
assert cel.evaluate("[[1, 2], [3]].flatten()", ctx) == [1, 2, 3]
assert cel.evaluate("[3, 1, 2].sort()", ctx) == [1, 2, 3]
assert cel.evaluate("lists.range(3)", ctx) == [0, 1, 2]
```

`lists.range` creates at most 1,000,000 elements, and raises `RuntimeError` for more.

`first` and `last` return CEL optional values, so combine them with the
optional member methods:

```python
import cel
from cel.stdlib import add_stdlib_to_context

ctx = cel.Context()
add_stdlib_to_context(ctx)

assert cel.evaluate("[10, 20, 30].first().value()", ctx) == 10
assert cel.evaluate("[].first().orValue(-1)", ctx) == -1
```

!!! info "`contains` and the built-in string overload"
    The built-in `contains` accepts only strings. The `lists` extension adds
    a multi-type `contains` for lists and maps, but the built-in string overload
    still takes precedence for `string.contains(string)`.

## Registering your own functions

Register your own functions with `add_function()`. Like those above, a function
registered under one name is callable both as `f(x)` and `x.f()`:

```python
import cel

ctx = cel.Context()
ctx.add_function("shout", lambda s: s.upper() + "!")

assert cel.evaluate('"hi".shout()', ctx) == "HI!"
assert cel.evaluate('shout("hi")', ctx) == "HI!"
```

See [Extending CEL](../tutorials/extending-cel.md) for more.
