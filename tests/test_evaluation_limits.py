"""The `timeout` and `max_iterations` limits on an evaluation."""

import time

import cel
import pytest

NUMBERS = {"n": list(range(1000))}
# A billion iterations: minutes of work if nothing stops it.
SLOW = "n.all(a, n.all(b, n.all(c, a + b + c >= 0)))"


def evaluate(expression, context=None, **limits):
    return cel.evaluate(expression, context, **limits)


def execute(expression, context=None, **limits):
    return cel.compile(expression).execute(context, **limits)


@pytest.fixture(params=[evaluate, execute], ids=["evaluate", "execute"])
def run(request):
    return request.param


@pytest.mark.parametrize("context", [NUMBERS, cel.Context(variables=NUMBERS)])
def test_timeout_stops_a_slow_expression(run, context):
    start = time.monotonic()
    with pytest.raises(TimeoutError, match="timeout=0.05"):
        run(SLOW, context, timeout=0.05)
    assert time.monotonic() - start < 5


def test_iterations_are_counted_over_the_whole_expression(run):
    # 2 outer iterations with 3 inner ones each.
    expression = "[1, 2].all(x, [1, 2, 3].all(y, x + y > 0))"
    assert run(expression, max_iterations=8) is True
    with pytest.raises(RuntimeError, match="max_iterations=7"):
        run(expression, max_iterations=7)


def test_max_iterations_zero_allows_no_macro(run):
    assert run("1 + 2", max_iterations=0) == 3
    with pytest.raises(RuntimeError, match="max_iterations=0"):
        run("[1].map(x, x)", max_iterations=0)


@pytest.mark.parametrize("expression", [f"{SLOW} || true", f"optional.of({SLOW}).orValue(true)"])
def test_limits_cannot_be_absorbed(run, expression):
    with pytest.raises(RuntimeError, match="max_iterations"):
        run(expression, NUMBERS, max_iterations=100)
    with pytest.raises(TimeoutError):
        run(expression, NUMBERS, timeout=0.01)


def test_the_limit_reached_first_is_reported(run):
    with pytest.raises(RuntimeError, match="max_iterations"):
        run(SLOW, NUMBERS, timeout=60, max_iterations=10)
    with pytest.raises(TimeoutError):
        run(SLOW, NUMBERS, timeout=0.01, max_iterations=10**12)


def test_limits_apply_to_one_evaluation():
    program = cel.compile("[1, 2, 3].map(x, x * k)")
    context = cel.Context(variables={"k": 2})
    with pytest.raises(RuntimeError):
        program.execute(context, max_iterations=2)
    assert program.execute(context, max_iterations=3) == [2, 4, 6]
    assert program.execute(context, max_iterations=3) == [2, 4, 6]
    assert program.execute(context) == [2, 4, 6]


def test_limits_work_with_functions_and_a_resolver(run):
    context = cel.Context(functions={"twice": lambda x: x * 2})
    context.set_variable_resolver(lambda name: [1, 2] if name == "items" else None)
    assert run("items.map(x, twice(x))", context, timeout=60, max_iterations=2) == [2, 4]
    with pytest.raises(RuntimeError, match="max_iterations=1"):
        run("items.map(x, twice(x))", context, max_iterations=1)


@pytest.mark.parametrize("timeout", [-1, float("nan"), float("inf")])
def test_invalid_timeout(run, timeout):
    with pytest.raises(ValueError, match="timeout must be"):
        run("1", timeout=timeout)


def test_a_timeout_too_long_to_represent_is_no_limit(run):
    assert run("[1].all(x, x > 0)", timeout=1e19) is True


def test_limits_are_keyword_only():
    with pytest.raises(TypeError):
        cel.evaluate("1", None, 1.0)
    with pytest.raises(TypeError):
        cel.compile("1").execute(None, 1.0)
