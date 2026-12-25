# CLI Reference

Reference for the `cel` command-line tool. For worked examples, see
[CLI Usage Recipes](../how-to-guides/cli-recipes.md).

## Synopsis

```bash
cel [OPTIONS] [EXPRESSION]
```

With no options, `cel` evaluates one expression and prints the result. Every
function in the [extended standard library](standard-library.md) is available without
any setup.

```bash
cel '1 + 2'                       # 3
cel '"hello world".substring(6)'  # world
```

Quote the expression with single quotes, so that the shell leaves `"`, `$` and `!`
alone. Put `--` before an expression that starts with a minus sign:

```bash
cel -- '-1 + 2'                   # 1
```

## Options

| Option | Description |
|--------|-------------|
| `-c`, `--context TEXT` | Variables, as a JSON object |
| `-f`, `--context-file PATH` | Load variables from a JSON file |
| `--file PATH` | Evaluate the expressions in a file, one per line |
| `-o`, `--output TEXT` | Output format: `auto` (default), `json`, `pretty` or `python` |
| `-i`, `--interactive` | Start the interactive REPL |
| `-t`, `--timing` | Print how long the evaluation took |
| `-v`, `--verbose` | Print the timing, the expression and the type of the result |
| `--version` | Print the version and exit |
| `-h`, `--help` | Print help and exit |

### Context

```bash
cel 'age >= 21' --context '{"age": 25}'
cel 'user.role == "admin"' --context-file user.json
```

If both are given, values in the file replace values of the same name in
`--context`. To read the context from standard input, use `/dev/stdin` as the file:

```bash
echo '{"age": 25}' | cel 'age >= 21' --context-file /dev/stdin
```

### Expression files

`--file` reads one expression per line and skips blank lines and lines that start
with `#`. All of them are evaluated against the same context, and the results are
printed as a table, or as JSON with `-o json`:

```bash
cel --file checks.cel --context-file config.json
```

An expression that fails is reported in the results and does not stop the rest.

### Output formats

| Format | Output |
|--------|--------|
| `auto` | The Python `str()` of the result, or a table for a long list or map |
| `json` | Indented JSON. Values JSON has no type for, such as timestamps, become strings |
| `pretty` | A table for a list or map, otherwise the value and its type |
| `python` | The Python `repr()` of the result |

`auto` prints Python values, so a boolean is `True` or `False` and null is `None`.
Use `-o json` for `true`, `false` and `null`.

Output is laid out for a terminal. When it is piped, it is wrapped or cut at 80
columns, unless the `COLUMNS` environment variable sets another width. If a program
has to read long results, use the [Python API](python-api.md).

## Interactive mode

`cel -i` starts a REPL with syntax highlighting, completion, and a history that is
kept in `~/.cel_history`. It accepts expressions and these commands:

| Command | Description |
|---------|-------------|
| `context` | Show the current variables |
| `context <json>` | Add or replace variables from a JSON object |
| `load <file>` | Add or replace variables from a JSON file |
| `history` | Show the last 10 expressions and their results |
| `help` | Show the commands |
| `exit`, `quit` | Leave the REPL. Ctrl-C and Ctrl-D work too |

```
cel> context {"user": {"name": "Alice", "role": "admin"}}
Context updated: user
cel> user.role == "admin"
True (bool)
Evaluated in 0.21ms
```

## Exit codes

| Code | Meaning |
|------|---------|
| 0 | The expression was evaluated, whatever its result |
| 1 | The expression failed, or the context could not be loaded |
| 2 | Unknown option or bad usage |

A result of `False` exits with 0, so a script has to compare the output:

```bash
if [ "$(cel 'user.role == "admin"' -f user.json)" = "True" ]; then
  echo "admin"
fi
```

With `--file`, the exit code is 0 even if some expressions failed.
