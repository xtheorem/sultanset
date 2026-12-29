# What does an older keyboard test suite miss?

When moving to a new version, return every newly required fully qualified
sequence in code point order. A sequence with several code points is
one key. This checks which tests are present, not whether a device
renders them correctly.

Use CPython 3.13 with the [candidate wheel](../../bindings/python/README.md#build-from-the-full-repository).
In an isolated environment with the wheel installed, run from the root.

```sh
python -m pip install pyroaring==1.2.0
python -B experiments/acceptance/emoji.py target/emoji --fetch
```

The [script](emoji.py) downloads five versioned files from
[Unicode](https://www.unicode.org/reports/tr51/) and checks SHA-256
before use. Omit `--fetch` for offline replay. The input files stay
outside the repository. The task uses every fully qualified entry in
emoji-test.txt in 15.0, 15.1 and 16.0. It checks the two newer lists
against emoji-zwj-sequences.txt for all sequences containing U+200D.

Use ten 21-bit digits. Add one to each code point, right pad with zeros
and interpret as a big-endian 210-bit integer. This preserves tuple
order including prefix cases. Longer sequences are rejected. The tuple
oracle takes a sorted set difference **before** conversion. All three
implementations must export both inputs exactly and reproduce the
ordered answer.

- Hash builds two Python sets and sorts the difference.
- Dictionary sorts the union, assigns row IDs, builds two PyRoaring
  bitmaps, subtracts and maps the IDs back to the original keys.
- SultanSet imports both inventories, subtracts and iterates in order.
  The finite difference can materialize full-width keys.

Timings are separate medians over 30 rotations, after a check of each
engine. Total covers both builds through the final result list, including
the shared dictionary. Parsing, common integer conversion, oracle,
verification, final teardown and file I/O are outside the clock.
Gap time reuses the two sets. It cannot stand in for end-to-end time.

Transfer columns total both inventories. Hash uses sorted 27-byte
records, dictionary sends that encoding of the union once plus two
serialized bitmaps, SultanSet sends two complete snapshots.
`zlib_bytes` applies level 9 separately to each component.
The last two columns replace the raw record streams with NUL-delimited
UTF-8 or unsigned base-128 gaps before compression. Each needs a decoder.
No framing for the out-of-band record formats, network protocol, index
rebuild, or decompression time is included. Empty cells are inapplicable.
None of these measures is peak RAM.
