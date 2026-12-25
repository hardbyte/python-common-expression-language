"""The parser's nesting limit applies to brackets and to chains of operators."""

import threading

import cel
import pytest

LIMIT = 96

CHAINS = {
    "add": lambda n: "1" + "+1" * n,
    "multiply": lambda n: "1" + "*1" * n,
    "compare": lambda n: "true" + "==true" * n,
    "select": lambda n: "x" + ".a" * n,
    "index": lambda n: "x" + "[0]" * n,
    "method": lambda n: "x" + ".f()" * n,
    "macro": lambda n: "[1]" + ".map(x, x)" * n,
}


@pytest.mark.parametrize("chain", CHAINS.values(), ids=CHAINS)
@pytest.mark.parametrize("length", [LIMIT + 1, 1_000, 40_000])
def test_long_chains_are_rejected(chain, length):
    with pytest.raises(ValueError, match="Recursion limit"):
        cel.compile(chain(length))


@pytest.mark.parametrize("chain", CHAINS.values(), ids=CHAINS)
def test_chains_up_to_the_limit_compile(chain):
    cel.compile(chain(LIMIT))


def test_evaluate_rejects_long_chains():
    with pytest.raises(ValueError, match="Recursion limit"):
        cel.evaluate(CHAINS["add"](40_000))
    assert cel.evaluate(CHAINS["add"](LIMIT)) == LIMIT + 1


def test_long_chain_before_a_syntax_error():
    with pytest.raises(ValueError):
        cel.compile("f(" + CHAINS["add"](40_000) + ", " + "?:" * 100 + ")")


@pytest.mark.parametrize("operator, value", [("&&", "true"), ("||", "false")])
def test_long_logical_chains_still_evaluate(operator, value):
    assert cel.evaluate(operator.join([value] * 40_000)) is (value == "true")


def test_long_list_still_evaluates():
    assert cel.evaluate("size([" + "1," * 40_000 + "1])") == 40_001


def test_limit_fits_in_a_small_thread_stack():
    results = []

    def evaluate():
        for expression in (CHAINS["add"](LIMIT), "[" * LIMIT + "]" * LIMIT):
            results.append(cel.evaluate(expression))

    previous = threading.stack_size(1024 * 1024)
    try:
        thread = threading.Thread(target=evaluate)
        thread.start()
    finally:
        threading.stack_size(previous)
    thread.join()
    assert results[0] == LIMIT + 1
    assert len(results) == 2
