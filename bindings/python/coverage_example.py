"""Which required test combinations has a log missed?

Paired with crates/sultanset/examples/coverage.rs, which prints the same lines.
"""
from sultanset import Schema, Set

schema = Schema({
    "os": ["linux", "mac", "windows"],
    "ipv6": bool,
    "retries": 4,
    "seed": 64,
})
# Linux needs every seed. Others need 1,000 seeds at up to three retries.
# Nobody runs IPv6 on Windows.
need = schema.require(
    {"os": "linux"},
    {"retries": range(4), "seed": range(1000)},
    exclude=[{"os": "windows", "ipv6": True}],
)

# The log: Linux seeds 0..500 on IPv4 without retries, one on a Mac.
log = [schema.key({"os": "linux", "ipv6": False, "retries": 0, "seed": s}) for s in range(500)]
log.append(schema.key({"os": "mac", "ipv6": True, "retries": 9, "seed": 7}))
stock = Set(log, width=schema.width)

report = need.coverage(stock)
print("required", report.required)
print("covered", report.covered)
print("missing", report.missing)
print("extra", report.extra)

# Asking for everything is refused before it fills memory. Ask for a few.
try:
    need.missing(stock, limit=100)
except OverflowError:
    gaps = need.first_missing(stock, 100)
else:
    raise AssertionError("expected a refusal")
print("listed", len(gaps))
for name, value in schema.row(gaps[0]).items():
    print(name, str(value).lower())
