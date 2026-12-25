# CLI Usage Recipes

Practical examples for the `cel` command-line tool. For every option and exit code,
see the [CLI Reference](../reference/cli-reference.md).

## Evaluate an expression

```bash
cel '1 + 2'                                  # 3
cel '10.0 * 3.5'                             # 35.0
cel '"Hello " + "World"'                     # Hello World
cel '[1, 2, 3].size()'                       # 3
cel '5 > 3'                                  # True
cel '5 > 3' -o json                          # true
```

CEL does not mix integers and doubles in arithmetic, so write `10.0 * 3.5`, not
`10 * 3.5`.

## Supply variables

```bash
# Inline
cel 'name + " is " + string(age)' --context '{"name": "Alice", "age": 30}'
# Alice is 30

# From a file
echo '{"user": {"name": "Bob", "role": "admin"}}' > user.json
cel 'user.name + " (" + user.role + ")"' --context-file user.json
# Bob (admin)

# From standard input
echo '{"login": "octocat", "public_repos": 8}' |
  cel 'login + " has " + string(public_repos) + " repos"' --context-file /dev/stdin
# octocat has 8 repos
```

Build inline JSON from shell variables with `jq`, which escapes them correctly:

```bash
cel 'branch == "main" || branch.startsWith("release-")' \
  --context "$(jq -n --arg branch "$GIT_BRANCH" '{branch: $branch}')"
```

## Use the result in a script

`cel` exits with 0 whenever the expression could be evaluated, including when the
result is `False`. Compare the output, and a failed evaluation counts as "no" too:

```bash
check() {
  [ "$(cel "$1" --context-file "$2")" = "True" ]
}

if check 'user.verified && user.role in ["admin", "moderator"]' user.json; then
  echo "User has the required permissions"
else
  echo "Access denied"
fi
```

The same function validates a set of configuration files:

```bash
for config in configs/*.json; do
  if check 'has(database.host) && database.host != "" && database.port < 65536' "$config"; then
    echo "$config is valid"
  else
    echo "$config is invalid"
  fi
done
```

`has()` takes a field selection such as `database.host`, not a string.

## Run many checks at once

Put one expression on each line. Blank lines and lines starting with `#` are skipped.

```bash
cat > checks.cel <<'EOF'
# Database
has(database.host) && database.host != ""
database.port > 0 && database.port < 65536

# Environment
env in ["development", "staging", "production"]
EOF

cel --file checks.cel --context-file config.json
```

This prints a table with each expression, its result and its timing.

## Process JSON records

`jq -c` gives one record per line, which `cel` can take as its context:

```bash
echo '{"users": [{"name": "Alice", "age": 30}, {"name": "Bob", "age": 17}]}' |
  jq -c '.users[]' |
  while read -r user; do
    cel 'name + (age >= 18 ? " (adult)" : " (minor)")' --context "$user"
  done
# Alice (adult)
# Bob (minor)
```

Each `cel` command starts a Python interpreter. For more than a few hundred records,
use the [Python API](../reference/python-api.md) and compile the expression once.

Lists can also be handled in a single expression:

```bash
cel 'users.filter(u, u.age >= 18).map(u, u.name).join(", ")' --context-file users.json
```

## Gate a CI job

```yaml
- name: Check deployment policy
  run: |
    result=$(cel 'branch == "main" && tests_passed' \
      --context "{\"branch\": \"$GITHUB_REF_NAME\", \"tests_passed\": $TESTS_PASSED}")
    [ "$result" = "True" ]
```

## Explore interactively

```
$ cel -i
cel> context {"users": [{"name": "Alice", "active": true}, {"name": "Bob", "active": false}]}
Context updated: users
cel> users.filter(u, u.active).size()
1 (int)
cel> users.exists(u, u.name == "Bob")
True (bool)
cel> exit
Goodbye!
```

`load context.json` reads variables from a file, and `context` on its own shows what
is loaded.

## Fix common errors

**`Undefined variable or function: 'x'`**: the context has no variable `x`. In a JSON
file, only the top-level keys are variables. `cel -v` shows how many were loaded.

**`Unsupported operation: string + int`** or **`No such overload`**: CEL does not
convert types for you. Use `string(age) + " years"`, or `int(text) > 10`. To see the
type of a value, evaluate `type(x)`, or use `-v`.

**`Failed to parse expression`**: the message points at the position in the
expression. If the expression looks right, check the shell quoting: use single quotes
around the whole expression.

**`No such option: -1`**: the expression starts with a minus sign. Put `--` before it.

**`Error: 'name'`**: the map has no key `name`. Test for it with `has(user.name)`, or
use `user.?name.orValue("unknown")`.

## Measure speed

`--timing` reports the time to parse and evaluate the expression, without Python's
start-up time:

```bash
cel 'user.role == "admin"' --context-file user.json --timing
```
