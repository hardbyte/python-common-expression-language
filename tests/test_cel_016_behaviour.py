"""Behaviour that came with the cel crate 0.15 and 0.16."""

from datetime import datetime, timezone

import cel
import pytest


@pytest.mark.parametrize(
    "expression, expected",
    [
        ('size("héllo")', 5),
        ('string(duration("1h30m"))', "5400s"),
        ('string(timestamp("2024-03-10T01:02:03.5Z"))', "2024-03-10T01:02:03.5Z"),
        ("0.0 / 0.0 < 1.0", False),
        ('bool("true")', True),
        ("string(true)", "true"),
        ('int(timestamp("1970-01-01T00:01:00Z"))', 60),
        ("timestamp(0)", datetime(1970, 1, 1, tzinfo=timezone.utc)),
        ('matches("abc", "b")', True),
        ('timestamp("2024-03-10T01:02:03Z").getHours("America/New_York")', 20),
        ("[1, 2, 3][1.0]", 2),
        ("{1: 2}[1u]", 2),
    ],
)
def test_builtins(expression, expected):
    assert cel.evaluate(expression) == expected


@pytest.mark.parametrize("expression", ['{"a": 1, "a": 2}', '{1: "a", 1u: "b"}'])
def test_repeated_map_keys_are_rejected(expression):
    with pytest.raises(ValueError, match="repeated key"):
        cel.evaluate(expression)


def test_nested_macro_variables_are_not_reported():
    program = cel.compile("rows.map(row, row.filter(cell, cell > limit))")
    assert program.variables() == ["limit", "rows"]


@pytest.mark.parametrize("name, builtin_call", [("size", 'size("abc")'), ("double", "double(3)")])
def test_function_named_like_a_builtin_extends_it(name, builtin_call):
    """The built-in keeps its own argument types; the Python function gets the rest."""
    context = cel.Context()
    context.add_function(name, lambda *args: "python")
    assert cel.evaluate(builtin_call, context) == 3
    assert cel.evaluate(f"{name}(1, 2)", context) == "python"
    assert cel.evaluate(f"{name}(1, 2)", {name: lambda *args: "python"}) == "python"


@pytest.mark.parametrize(
    "expression, expected",
    [
        ("user.?name.orValue('none')", "Ada"),
        ("user.?email.orValue('none')", "none"),
        ("user.?profile.?email.orValue('none')", "none"),
        ("user.?profile.email.orValue('none')", "none"),
        ("[1, 2][?0].orValue(0)", 1),
        ("[1, 2][?5].orValue(0)", 0),
        ("{'a': 1}[?'b'].hasValue()", False),
        ("{'id': 7, ?'email': user.?email}", {"id": 7}),
        ("[1, ?user.?email, ?user.?name]", [1, "Ada"]),
        ("optional.of(2).optMap(x, x * 2).value()", 4),
        ("optional.of(2).optFlatMap(x, optional.none()).hasValue()", False),
    ],
)
def test_optional_syntax(expression, expected):
    assert cel.evaluate(expression, {"user": {"name": "Ada"}}) == expected


def test_optional_syntax_returns_optional_value():
    program = cel.compile("user.?email")
    assert program.execute({"user": {}}).has_value() is False
    assert program.execute({"user": {"email": "a@b"}}).value() == "a@b"


@pytest.mark.parametrize(
    "expression, expected",
    [
        ("cel.bind(x, 5, x * x)", 25),
        ("cel.bind(x, 2, cel.bind(y, x + 1, x * y))", 6),
        ("[10, 20].all(i, v, v > i)", True),
        ("{'a': 1, 'b': 5}.exists(k, v, k == 'b' && v == 5)", True),
        ("[1, 2].existsOne(i, v, v == 1)", True),
        ("[10, 20].transformList(i, v, v + i)", [10, 21]),
        ("[10, 20].transformList(i, v, i > 0, v + i)", [21]),
        ("{'a': 1, 'b': 5}.transformMap(k, v, v * 2)", {"a": 2, "b": 10}),
        ("{'a': 1, 'b': 5}.transformMap(k, v, v > 1, v * 2)", {"b": 10}),
        ("{'a': 1}.transformMapEntry(k, v, {v: k})", {1: "a"}),
    ],
)
def test_extension_macros(expression, expected):
    assert cel.evaluate(expression) == expected
    assert cel.evaluate(expression, cel.Context()) == expected


@pytest.mark.parametrize(
    "expression, variables",
    [
        ("cel.bind(x, a, x * b)", ["a", "b"]),
        ("rows.transformList(i, v, i * v + a)", ["a", "rows"]),
        ("user.?name", ["user"]),
    ],
)
def test_variables_of_new_syntax(expression, variables):
    assert cel.compile(expression).variables() == variables


def test_resolver_receives_plain_names_only():
    asked = []

    def resolve(name):
        asked.append(name)
        return {"b": {"c": 1}} if name == "a" else None

    context = cel.Context()
    context.set_variable_resolver(resolve)
    assert cel.evaluate("a.b.c", context) == 1
    assert set(asked) == {"a"}


@pytest.mark.parametrize(
    "expression, signature",
    [
        ("size(1)", r"'size' applied to '\(int\)'"),
        ("'a'.startsWith(1)", r"'startsWith' applied to 'string\.\(int\)'"),
        ("1 && true", r"'_&&_' applied to '\(int, bool\)'"),
    ],
)
def test_overload_errors_name_the_call(expression, signature):
    with pytest.raises(TypeError, match="No such overload: .*" + signature):
        cel.evaluate(expression)


def test_negating_the_smallest_int_overflows():
    with pytest.raises(OverflowError, match="when negating -9223372036854775808"):
        cel.evaluate("-x", {"x": -(2**63)})


def test_a_deciding_element_hides_an_error():
    assert cel.evaluate("[0, 1].exists(x, 1 / x == 1)") is True
    assert cel.evaluate("[0, 2].all(x, 1 / x == 1)") is False


def test_dotted_variable_wins_over_field():
    assert cel.evaluate("a.b", {"a.b": 1, "a": {"b": 2}}) == 1


def test_string_of_invalid_utf8_is_an_error():
    with pytest.raises(RuntimeError):
        cel.evaluate(r'string(b"\xff")')
