# Security policy

## Supported versions

Security fixes go into the latest release on
[PyPI](https://pypi.org/project/common-expression-language/). Older versions are
not patched, so please upgrade to the latest release.

## Reporting a vulnerability

Please report vulnerabilities privately, not in a public issue, pull request or
discussion:

[**Report a vulnerability**](https://github.com/hardbyte/python-common-expression-language/security/advisories/new)

Include what you can of:

- the affected version, Python version and platform
- a minimal expression, context or script that reproduces the problem
- the impact you expect, and who is affected

You should get a first reply within 7 days. Once a report is confirmed, we agree
on a disclosure date with you, release a fix, and publish a GitHub security
advisory with a CVE ID where one applies. Reporters are credited unless they
prefer not to be.

## Vulnerabilities in dependencies

Expressions are parsed and evaluated by the
[`cel`](https://github.com/cel-rust/cel-rust) crate. If a problem is in that
crate, please report it to that project. If you are not sure where it belongs,
report it here.
