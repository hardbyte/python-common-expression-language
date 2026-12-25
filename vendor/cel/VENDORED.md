# Vendored `cel` crate

This is the [`cel`](https://crates.io/crates/cel) crate, version 0.14.5, with the
three commits of [cel-rust#469](https://github.com/cel-rust/cel-rust/pull/469)
backported to `src/parser/parser.rs`:

- `5c734b0` count chains of operators against the recursion limit
- `c3d0e8c` drop the parse tree of a long chain without recursing
- `9022946` drop a parse abandoned on the recovery limit without recursing

Benches, dev-dependencies and the changelog are left out. Nothing else differs
from the published crate.

Upstream ships these commits in 0.15.1 and 0.16.1, which also change the API and
some evaluation results. Delete this directory and depend on crates.io again when
moving to one of those.
