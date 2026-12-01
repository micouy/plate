# Security

Please report a vulnerability privately through
[GitHub's form](https://github.com/micouy/plate/security/advisories/new), not in a public issue. Include what
an attacker can do and how to reproduce it.

Plate runs on your machine and listens on loopback only. It refuses requests whose Host isn't local and
browser requests from other origins, so a web page you visit can't read or change your cards. Its data stays
in `~/.plate`, readable only by you. Reports that break any of this are the most useful.
