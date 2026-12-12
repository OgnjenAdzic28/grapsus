# Security policy

A compiler runs on code its user may not have written, and runs that code's build scripts and
macros. Bugs that let source code make Grapsus do something the user did not ask for matter, and so
do bugs that make it produce a binary that behaves differently from the source.

## Reporting a vulnerability

Please report it privately through GitHub: open the repository's **Security** tab and choose
**Report a vulnerability**. Don't open a public issue.

Include what you did, what happened and what you expected. You'll get a reply within a week.

## Scope

In scope: Grapsus's own code.

Out of scope: vulnerabilities in `rustc`, LLVM or a crate being compiled. Report those to their
maintainers.

Grapsus has no released version yet, so there are no supported versions to list.
