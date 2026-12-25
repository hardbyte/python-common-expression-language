"""Nesting limit applied when Python values are converted to CEL."""

import threading
from collections import UserDict

import cel
import pytest

LIMIT = 128


def nested_list(depth):
    value = 1
    for _ in range(depth):
        value = [value]
    return value


def nested_dict(depth):
    value = 1
    for _ in range(depth):
        value = {"a": value}
    return value


def nested_optional(depth):
    value = 1
    for _ in range(depth):
        value = cel.OptionalValue.of(value)
    return value


def cyclic_list():
    value = []
    value.append(value)
    return value


def cyclic_dict():
    value = {}
    value["self"] = value
    return value


def cyclic_tuple():
    inner = []
    value = (inner,)
    inner.append(value)
    return value


def cyclic_mapping():
    value = UserDict()
    value["self"] = value
    return value


BAD = [
    cyclic_list,
    cyclic_dict,
    cyclic_tuple,
    cyclic_mapping,
    lambda: nested_list(LIMIT + 1),
    lambda: nested_dict(LIMIT + 1),
    lambda: nested_list(50_000),
]


@pytest.mark.parametrize("make", BAD)
def test_dict_context(make):
    with pytest.raises(ValueError, match="nested more than"):
        cel.evaluate("true", {"x": make()})


@pytest.mark.parametrize("make", BAD)
def test_context_object(make):
    with pytest.raises(ValueError, match="nested more than"):
        cel.Context(variables={"x": make()})
    context = cel.Context()
    with pytest.raises(ValueError, match="nested more than"):
        context.add_variable("x", make())
    with pytest.raises(ValueError, match="nested more than"):
        context.update({"x": make()})


def test_program_execute():
    with pytest.raises(ValueError, match="nested more than"):
        cel.compile("true").execute({"x": cyclic_list()})


def test_python_function_result():
    with pytest.raises(RuntimeError, match="nested more than"):
        cel.evaluate("f()", {"f": cyclic_list})


def test_optional_value():
    with pytest.raises(ValueError, match="nested more than"):
        cel.OptionalValue.of(cyclic_list())


def test_wrapping_optionals_counts_towards_the_limit():
    nested_optional(LIMIT)
    with pytest.raises(ValueError, match="nested more than"):
        nested_optional(50_000)


def test_optional_contents_count_towards_the_limit():
    optional = cel.OptionalValue.of(nested_list(LIMIT - 1))
    assert cel.evaluate("x.value()", {"x": optional}) == nested_list(LIMIT - 1)
    for value in ([optional], {"a": optional}, cel.OptionalValue.of(nested_list(LIMIT))):
        with pytest.raises(ValueError, match="nested more than"):
            cel.evaluate("true", {"x": value})


def test_shared_optional_contents_are_measured_once():
    # Each level refers to the previous one twice: 2**50 paths, 50 distinct lists.
    value = cel.OptionalValue.of(1)
    for _ in range(50):
        value = cel.OptionalValue.of([value, value])
    assert value.has_value()


@pytest.mark.parametrize("make", [nested_list, nested_dict])
def test_limit_fits_in_a_small_thread_stack(make):
    results = []
    previous = threading.stack_size(512 * 1024)
    try:
        thread = threading.Thread(
            target=lambda: results.append(cel.evaluate("x", {"x": make(LIMIT)}))
        )
        thread.start()
    finally:
        threading.stack_size(previous)
    thread.join()
    assert results == [make(LIMIT)]


def test_variable_resolver_treats_it_as_not_handled():
    context = cel.Context()
    context.set_variable_resolver(lambda name: cyclic_list())
    with pytest.raises(RuntimeError, match="Undefined variable"):
        cel.evaluate("x", context)


@pytest.mark.parametrize("make", [nested_list, nested_dict])
@pytest.mark.parametrize("depth", [1, 20, LIMIT])
def test_ordinary_nesting_round_trips(make, depth):
    assert cel.evaluate("x", {"x": make(depth)}) == make(depth)


def test_shared_but_not_cyclic_value():
    shared = [1, 2]
    assert cel.evaluate("x", {"x": [shared, shared]}) == [[1, 2], [1, 2]]


def test_other_conversion_errors_keep_their_message():
    with pytest.raises(ValueError, match="Failed to convert PyDict value to Value"):
        cel.evaluate("true", {"x": {"a": object()}})
