# Reporting security issues

Use [Report a vulnerability](https://github.com/xtheorem/sultanset/security/advisories/new)
when available. If the form is unavailable and you have no private
contact, open a [contact request](https://github.com/xtheorem/sultanset/issues/new)
titled "Request for a private reporting channel". Include no vulnerability
details, attachments or reproduction steps in that request. Wait for a
maintainer to establish a private channel before sharing the report.

Include the version or commit, platform, enabled features, affected API,
expected behavior and a minimal reproducer with synthetic data. Remove
credentials, customer records and local paths. Do not attach production
databases or private inventories.

## Operating assumptions

Use a trusted local directory for the single-writer store and keep its
sidecars together. A snapshot checksum detects accidental corruption.
Authenticate the source separately. Apply finite limits to imports,
decoding, enumeration and exported results. A compact rule may describe
more members than a machine can materialize.

The 0.2 line is for early adopters. No long-term support window has been
announced. Retain original data when testing experimental formats.
