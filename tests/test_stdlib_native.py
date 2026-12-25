"""How cel.stdlib picks between the cel crate's functions and the Python ones."""

import cel
import pytest
from cel.stdlib import STDLIB_FUNCTIONS, add_stdlib_to_context


@pytest.fixture
def ctx():
    context = cel.Context()
    add_stdlib_to_context(context)
    return context


@pytest.fixture
def python_ctx():
    """The same functions, always using their Python implementation."""
    context = cel.Context()
    for name, function in STDLIB_FUNCTIONS.items():
        context.add_function(name, function)
    return context


@pytest.mark.parametrize(
    "expression",
    [
        "math.abs(5u)",
        "math.sign(5u)",
        "math.bitAnd(6u, 3u)",
        "math.greatest(1u, 3u)",
        "math.greatest(1u, 3u, 2u)",
        "math.least([1u, 3u])",
        "max(1u, 3u)",
        "min([1u, 3u])",
        "[1u, 2u].reverse()[0]",
        "[2u, 1u].sort()[0]",
        "[2u, 2u].distinct()[0]",
        "[[1u], [2u]].flatten()[0]",
        "[1u, 2u, 3u].slice(1, 2)[0]",
    ],
)
def test_uint_is_kept(ctx, python_ctx, expression):
    assert cel.evaluate(f"type({expression}) == uint", ctx) is True
    assert cel.evaluate(f"type({expression}) == uint", python_ctx) is False


def test_nanosecond_durations_are_kept(ctx):
    expression = '[duration("2ns"), duration("1ns")].sort()[0] == duration("1ns")'
    assert cel.evaluate(expression, ctx) is True


def test_bit_operations_on_large_uints(ctx):
    assert cel.evaluate("math.bitNot(0u)", ctx) == 2**64 - 1
    assert cel.evaluate("math.bitOr(18446744073709551615u, 1u)", ctx) == 2**64 - 1


def test_booleans_are_not_integers(ctx):
    assert cel.evaluate("[true, 1, 0, false].distinct()", ctx) == [True, 1, 0, False]
    assert cel.evaluate("sets.intersects([true, false], [1, 2])", ctx) is False


@pytest.mark.parametrize(
    "method, function",
    [
        ('"hello".charAt(1)', 'charAt("hello", 1)'),
        ('"a,b".split(",")', 'split("a,b", ",")'),
        ('["a", "b"].join("-")', 'join(["a", "b"], "-")'),
        ("[3, 1, 2].sort()", "sort([3, 1, 2])"),
        ("[3u, 1u].max()", "max([3u, 1u])"),
    ],
)
def test_methods_and_free_functions_agree(ctx, method, function):
    assert cel.evaluate(method, ctx) == cel.evaluate(function, ctx)


@pytest.mark.parametrize(
    "expression, expected",
    [
        ("[2.5, 1, 3u].sort()", [1, 2.5, 3]),
        ("[[2], [1]].sort()", [[1], [2]]),
        ('math.greatest(["a", "b"])', "b"),
        ('max("a", "b")', "b"),
        ("math.floor(3)", 3.0),
        ('base64.encode("hi")', "aGk="),
        ("[1, 2].contains(2)", True),
    ],
)
def test_arguments_without_a_native_overload_use_python(ctx, expression, expected):
    assert cel.evaluate(expression, ctx) == expected


class TestReplacingAFunction:
    @pytest.mark.parametrize("expression", ['"abc".charAt(0)', 'charAt("abc", 0)'])
    def test_with_add_function(self, ctx, expression):
        ctx.add_function("charAt", lambda s, i: "mine")
        assert cel.evaluate(expression, ctx) == "mine"

    def test_with_update(self, ctx):
        ctx.update({"charAt": lambda s, i: "mine"})
        assert cel.evaluate('"abc".charAt(0)', ctx) == "mine"

    def test_the_last_registration_wins(self):
        context = cel.Context(functions={"charAt": lambda s, i: "mine"})
        add_stdlib_to_context(context)
        assert cel.evaluate('"abc".charAt(0)', context) == "a"


def test_only_the_chosen_libraries_are_added():
    context = cel.Context()
    add_stdlib_to_context(context, extensions=["strings"])
    assert cel.evaluate('"abc".reverse()', context) == "cba"
    with pytest.raises(RuntimeError, match="sort"):
        cel.evaluate("[2, 1].sort()", context)


def test_another_context_is_not_affected(ctx):
    assert cel.evaluate("math.abs(-1)", ctx) == 1
    with pytest.raises(RuntimeError):
        cel.evaluate("math.abs(-1)", cel.Context())


@pytest.mark.parametrize("size", ["-1", "1000001", "9223372036854775807"])
def test_range_rejects_sizes_out_of_bounds(ctx, size):
    with pytest.raises(RuntimeError, match="size must be between 0 and 1000000"):
        cel.evaluate(f"lists.range({size})", ctx)


def test_range_up_to_the_limit(ctx):
    assert cel.evaluate("lists.range(1000000).size()", ctx) == 1_000_000


def test_functions_lists_the_python_implementations(ctx):
    assert ctx.functions["charAt"] is STDLIB_FUNCTIONS["charAt"]


def test_works_with_compiled_programs_and_limits(ctx):
    program = cel.compile("lists.range(5).map(i, math.abs(i - 2)).sort()")
    assert program.execute(ctx, max_iterations=100) == [0, 1, 1, 2, 2]
