# payroll

## Formula language

Pay items are named formulas in a small language of their own (#171, #172). The code is `crates/plugins/payroll/src/formula.rs`.

- Numbers: `12`, `12.5`, `.5`, up to six decimals. They are fixed-point, so `0.1 + 0.2` is exactly `0.3`.
- Names: lowercase letters, digits and `_`, at most 40 characters, not starting with a digit. A name is a variable the pay run supplies.
- Operators: `+ - * /`, unary `-`, brackets, and the comparisons `< <= > >= == !=`, which give 1 or 0.
- Functions: `min(a, b, ...)`, `max(a, b, ...)`, `round(x, places)` with places a whole number 0 to 6, and `if(condition, a, b)`, which runs only the branch it takes.
- Nothing else parses: no strings, no `^` or `%`, no unknown functions, no comments. A formula is at most 500 characters and 32 levels deep.

Money enters as whole minor units (pence or cents). `round(x, 0)` brings a result back to whole units, rounding half away from zero. Division by zero and overflow are errors, never guesses.

Decision: comparisons are part of the grammar because `if` needs a condition. BUILD.md lists `if` without saying how conditions are written, so this is the smallest reading that works. It is easy to change before pay items exist.
