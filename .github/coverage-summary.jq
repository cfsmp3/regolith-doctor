# The line coverage of each crate and of the workspace, as a Markdown table,
# from `cargo llvm-cov report --json --summary-only`. A crate's numbers are
# the sum of its files', which is how llvm-cov's own total is made.
.data[0] as $d
| def pct(covered; count): if count == 0 then "-" else "\((10000 * covered / count | floor) / 100)%" end;
  ["| Crate | Lines | Missed | Line cover |", "|---|---:|---:|---:|"]
  + ([$d.files[]
      | (.filename | capture("crates/(?<c>[^/]+)/").c) as $crate
      | {crate: $crate, count: .summary.lines.count, covered: .summary.lines.covered}]
     | group_by(.crate)
     | map({crate: .[0].crate, count: (map(.count) | add), covered: (map(.covered) | add)})
     | map("| `\(.crate)` | \(.count) | \(.count - .covered) | \(pct(.covered; .count)) |"))
  + ["| **Workspace** | \($d.totals.lines.count) | \($d.totals.lines.count - $d.totals.lines.covered) | \(pct($d.totals.lines.covered; $d.totals.lines.count)) |"]
| .[]
