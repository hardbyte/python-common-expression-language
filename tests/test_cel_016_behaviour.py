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
