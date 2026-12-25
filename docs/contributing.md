# Developer Guide

Welcome to the python-common-expression-language development guide! This document is for contributors who want to understand the codebase architecture, development workflow, and how we maintain compatibility with the upstream CEL specification.

## Project Architecture

### Core Components

This Python package provides bindings for Google's Common Expression Language (CEL) using a Rust backend:

```mermaid
%%{init: {"flowchart": {"padding": 20}}}%%
flowchart LR
    subgraph Python["&nbsp;&nbsp;🐍 Python Layer&nbsp;&nbsp;"]
        API["&nbsp;&nbsp;cel.evaluate()<br/>&nbsp;&nbsp;Context class<br/>&nbsp;&nbsp;CLI tool&nbsp;&nbsp;"]
    end
    
    subgraph Rust["&nbsp;&nbsp;🦀 Rust Wrapper (PyO3)&nbsp;&nbsp;"]
        Wrapper["&nbsp;&nbsp;Type conversion<br/>&nbsp;&nbsp;Error handling<br/>&nbsp;&nbsp;Function calls&nbsp;&nbsp;"]
    end
    
    subgraph CEL["&nbsp;&nbsp;⚡ CEL Engine (upstream)&nbsp;&nbsp;"]
        Engine["&nbsp;&nbsp;CEL parser<br/>&nbsp;&nbsp;Expression evaluation<br/>&nbsp;&nbsp;Built-in functions&nbsp;&nbsp;"]
    end
    
    Python --> Rust
    Rust --> CEL
    
    style Python fill:#e8f4f8,color:#2c3e50
    style Rust fill:#fdf2e9,color:#2c3e50  
    style CEL fill:#f0f9ff,color:#2c3e50
```

**Key Files:**

- `src/lib.rs` - Main evaluation engine and type conversions
- `src/context.rs` - Context management and Python function integration  
- `python/cel/` - Python module structure and CLI
- `python/cel/stdlib.py` - Extended standard library: names, libraries and Python versions
- `src/stdlib.rs` - Runs the native versions of those functions where the crate has them
- `tests/` - Test suite, including the Python examples in `docs/`

### Dependencies

- **[cel crate](https://crates.io/crates/cel)** - The Rust CEL implementation we wrap
- **[PyO3](https://pyo3.rs/)** - Python-Rust bindings framework
- **[maturin](https://www.maturin.rs/)** - Build system for Python extensions

## Development Workflow

### Setup

```bash
# Clone and setup development environment
git clone https://github.com/hardbyte/python-common-expression-language.git
cd python-common-expression-language

# Install development dependencies
uv sync --dev
# → Installing project dependencies and development tools

# Build the Rust extension
uv run maturin develop

# Run tests to verify setup
uv run pytest
```

### Code Organization

```
python-common-expression-language/
├── src/                    # Rust source code
│   ├── lib.rs             # Main module & evaluation engine
│   └── context.rs         # Context management
├── python/                # Python module
│   └── cel/               # Python package
├── tests/                 # Test suite
│   ├── test_basics.py     # Core functionality
│   ├── test_arithmetic.py # Arithmetic operations
│   └── test_upstream_improvements.py  # Future compatibility
├── docs/                  # Documentation
├── examples/              # Benchmark script
└── pyproject.toml         # Python package configuration
```

### Testing Strategy

We maintain comprehensive test coverage across multiple categories:

```bash
# Run all tests
uv run pytest

# Run one file
uv run pytest tests/test_arithmetic.py

# Run with coverage of the Python code
uv run pytest --cov=cel
```

`tests/test_docs.py` runs every Python block in `docs/`. Blocks in one file share
their variables, and an example that shows a result should `assert` it. The README and
the shell examples are not run, so check those by hand when you change them.

## Upstream Compatibility Strategy

One of our key challenges is staying compatible with the evolving upstream `cel` crate while providing a stable Python API.

### Monitoring Upstream Changes

We use a proactive detection system to monitor for upstream improvements:

**Location**: `tests/test_upstream_improvements.py`

#### Detection Methodology

1. **Negative Detection**: Tests that verify current limitations still exist
2. **Positive Detection**: Expected failures (`@pytest.mark.xfail`) ready to pass when features arrive

```python
import pytest
import cel

# Example: Detecting when string functions become available
def test_lower_ascii_not_implemented():
    """When this test starts failing, lowerAscii() is available without cel.stdlib."""
    with pytest.raises(RuntimeError, match="Undefined variable or function.*lowerAscii"):
        cel.evaluate('"HELLO".lowerAscii()')

@pytest.mark.xfail(reason="Mixed arithmetic is not supported upstream", strict=False)
def test_mixed_arithmetic_expected_behavior():
    """This test will pass if upstream adds mixed int/uint arithmetic."""
    assert cel.evaluate("1 + 2u") == 3
```

#### What is not native yet

| Area | Status |
|------|--------|
| `sum`, `first`, `last`, and `contains` for lists and maps, in `cel.stdlib` | Written in Python; the crate has no such functions |
| `format` and `sortBy` | In the crate, not exposed yet |
| `network` functions (`ip()`, `cidr()`) | In the crate, not exposed: their values have no Python conversion yet |
| Mixed arithmetic (`int + uint`, `int + double`) | Not supported. CEL has no implicit conversion, so this may never change |
| `fold` / `reduce` | Not in the crate |
| Protobuf messages, type checking | Not exposed |

#### Running Detection Tests

```bash
uv run pytest tests/test_upstream_improvements.py -v
```

**Interpreting Results:**

- **PASSED** = Limitation still exists (expected)
- **XFAIL** = Expected failure (ready for when feature arrives)
- **XPASS** = 🎉 Feature now available! (remove xfail marker)

### Dependency Update Process

When updating the `cel` crate dependency:

1. **Run detection tests first** to identify new capabilities
2. **Update Cargo.toml** with new version
3. **Fix compilation issues** (API changes)
4. **Remove xfail markers** for now-passing tests  
5. **Compare results** between the old and new versions over a wide set of expressions, and list every change in `CHANGELOG.md`  
6. **Update documentation** to reflect new features
7. **Test thoroughly** to ensure no regressions

## Code Style & Conventions

### Rust Code

```rust
// Follow standard Rust conventions
use ::cel::objects::TryIntoValue;
use ::cel::Value;

// Document complex functions
/// Converts a Python object to a CEL Value with proper error handling
pub fn python_to_cel_value(obj: &PyAny) -> PyResult<Value> {
    // Implementation...
}
```

### Python Code

```python
from typing import Optional, Union, Dict, Any, Callable
import cel

# Type hints for public APIs
def evaluate(expression: str, context: Optional[Union[Dict[str, Any], 'Context']] = None) -> Any:
    """Evaluate a CEL expression with optional context."""
    pass

# Comprehensive docstrings  
def add_function(self, name: str, func: Callable) -> None:
    """Add a Python function to the CEL evaluation context.
    
    Args:
        name: Function name to use in CEL expressions
        func: Python callable to invoke
        
    Example:
        >>> context = cel.Context()
        >>> context.add_function("triple", lambda x: x * 3)
        >>> cel.evaluate("triple(14)", context)
        42
    """
```

### Type Checking Support

This package includes manual type stub files (`.pyi`) for the PyO3 Rust extension to support static type checking.

**Type checker verification:**
```bash
uvx ty check your_file.py      # ✅ Should pass without "no member" errors
uvx mypy your_file.py          # ✅ Works with proper MYPYPATH setup
```

See https://pyo3.rs/main/type-stub to opt-in to the automated types when implemented in Maturin.

## Debugging & Troubleshooting

### Common Issues

**Build Failures:**
```bash
# Clean rebuild
uv run maturin develop --release

# Check Rust toolchain
rustc --version
cargo --version
```

**Test Failures:**
```bash
# Run one test with full output
uv run pytest tests/test_context.py -v -s

# Stop in the debugger on failure
uv run pytest tests/test_context.py --pdb
```

If a change to the Rust code seems to have no effect, rebuild the extension with
`uv run maturin develop`.

### Performance

```bash
# Compare evaluate() with compile() + execute()
uv run python examples/performance/compile_execute_benchmark.py
```

Build with `uv run maturin develop --release` first. A debug build is many times slower.

## Release Process

1. **Version bump** - update `version` in `Cargo.toml`. `pyproject.toml` takes its
   version from there via maturin, so `Cargo.toml` is the single source; run
   `cargo check` afterwards so `Cargo.lock` picks up the new version.
2. **Changelog** - turn the `Unreleased` section of `CHANGELOG.md` into a dated
   `## [X.Y.Z] - YYYY-MM-DD` section. The release job uses that section verbatim as
   the GitHub release notes, so it is worth writing well.
3. **Tag** - merge those changes, then tag the merge commit and push the tag:

   ```bash
   git tag -a vX.Y.Z -m "vX.Y.Z" && git push origin vX.Y.Z
   ```

Pushing the tag runs the full test matrix, builds wheels for every supported
platform plus the sdist, uploads them to PyPI, and creates the GitHub release for
the tag with the changelog section as its notes and the built artifacts attached.
Pushing the tag is the only manual step. Publishing a release with a new tag from
GitHub's releases page works too: it creates the tag, and the job then attaches the
artifacts to the release you wrote.

PyPI uploads use [trusted publishing](https://docs.pypi.org/trusted-publishers/):
the `release` job mints a short-lived OIDC token from GitHub rather than using a
stored API token. The publisher is registered on PyPI against this repository, the
`ci.yml` workflow and the `pypi` environment, so renaming the workflow file or the
environment means updating the trusted publisher on PyPI as well.

