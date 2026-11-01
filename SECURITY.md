# Security Policy

## Reporting a vulnerability

Please do not open a public issue for security vulnerabilities, especially anything affecting data integrity, crash safety, or the on-disk format.

Report privately to: **[SECURITY CONTACT — to be set before publishing]**

Include:

- A description of the issue and its impact (for example, data loss, corruption that goes undetected, or privilege escalation)
- Steps or a disk image that reproduces it
- The commit or version affected

We aim to acknowledge reports within 5 business days.

## Scope

In scope: the `tpt-filesystem-*` crates, on-disk parsers, the FUSE driver, and the tooling in this repository.

Out of scope: the separate `tpt-filesystem-linux` kernel module repository (report there), and third-party dependencies (report upstream, and let us know).
