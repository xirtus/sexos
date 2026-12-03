# Wave 31, Lane 4 — CSS Selectors Level 4, Nesting, Math Functions, Custom Properties & Conditional Rules Ledger

- **Date**: 2026-12-03
- **Branch**: `next-wave/w31-l4-css4-selectors`
- **Worktree**: `/Users/xmacbookm5/Projects/Sex/.worktrees/next-wave/l4-storage-net-speed`
- **Exclusive Scope**: `crates/sex-html/src/css4_selectors_funcs.rs`, `docs/handoff/ledger/2026-12-03-w31-l4-css4-selectors.md`
- **Integration Note**: `crates/sex-html/src/lib.rs` was intentionally left untouched to guarantee zero merge conflicts; integration only needs `pub mod css4_selectors_funcs;` in `crates/sex-html/src/lib.rs`.

## Implemented Changes

### `crates/sex-html/src/css4_selectors_funcs.rs` (2,286 lines)
- Pure `#![no_std]` + `alloc` implementation with `#![forbid(unsafe_code)]` and zero external crate dependencies.
- **Selectors Level 4 Parser, Matcher & Specificity Calculator (`Selector4`, `Specificity(u32, u32, u32)`, `DomTree`)**:
  - Parses and matches type, universal, ID, class, attribute (`=`, `~=`, `|=`, `^=`, `$=`, `*=`, `i`/`s` flags), combinators (` `, `>`, `+`, `~`), pseudo-elements, and state/structural pseudo-classes.
  - Supports `:is(S1, S2)` (forgiving selector list, highest-argument specificity), `:where(S1, S2)` (always `Specificity(0, 0, 0)`), `:not(S1, S2)` (Selectors-4 list, highest-argument specificity), `:has(> img, .badge)` (child, descendant, next-sibling, and subsequent-sibling relational lookahead), and `:nth-child(An+B [of S])` / `:nth-last-child(An+B [of S])` (`odd`, `even`, `2n+1`, `-n+3`, etc.).
- **CSS Nesting Desugarer (`desugar_nested_css`, `desugar_nested_css_to_string`, `FlatCssRule`)**:
  - Flattens explicit `&` (`&.active`, `& > .item`, `.dark &`), implicit descendant/combinator nesting, multi-level nesting, selector lists, and nested conditional `@media`/`@supports` blocks with at-rule bubbling.
- **CSS Math Functions Evaluator (`eval_css_math`, `LengthContext`, `MathError`)**:
  - Evaluates `calc()`, `min()`, `max()`, and `clamp(min, val, max)` with full operator precedence (`+`, `-`, `*`, `/`, unary signs, nested parentheses) and mixed units (`px`, `%`, `em`, `rem`, `vw`, `vh`, `dvh`, `svh`, `lvh`, `vmin`, `vmax`, `pt`, `cm`, `mm`, `in`, `ch`).
  - Guards divide-by-zero cleanly with `MathError::DivisionByZero` and rejects non-finite results and excessive recursion.
- **CSS Custom Properties (`CustomPropertyEnv`, `PropertyRegistration`, `PropertySyntax`, `parse_at_property`)**:
  - Resolves `var(--name, fallback)` with nested fallbacks, multi-`var()` substitution, scoped inheritance (`child_scope()`), cycle detection (breaking cycles to guaranteed-invalid `None` without infinite recursion), and `@property` typed validation (`<length>`, `<color>`, `<number>`, `<integer>`, `<percentage>`, `<length-percentage>`, unions, `inherits`, `initial-value`).
- **`@media` & `@supports` Conditional Rule Evaluator (`eval_media_query`, `MediaEnv`, `eval_supports_query`, `SupportsRegistry`)**:
  - Evaluates `(min-width: ...)`, `(max-width: ...)`, range syntax (`width >= 1024px`), `(prefers-color-scheme: dark|light)`, `(prefers-reduced-motion: reduce|no-preference)`, `(hover: hover|none)`, `(pointer: ...)`, `(orientation: ...)`, resolution queries, and `@supports` declaration + `selector(...)` checks with `and` / `or` / `not` and nested parentheses.

## Verification

| Check | Result |
| --- | --- |
| `rustc --edition=2021 --test -D warnings crates/sex-html/src/css4_selectors_funcs.rs -o /tmp/w31_l4_test && /tmp/w31_l4_test` | **PASS** (12 passed, 0 failed, 0 warnings) |
| `#![no_std]` submodule compile check (`rustc --edition=2021 --crate-type=lib -D warnings`) | **PASS** (0 warnings, 0 errors) |
| Line count guardrail (`< 2,500` lines) | **PASS** (2,286 lines) |

### Unit Test Coverage (12 tests)
1. `test_has_child_descendant_and_sibling_matching`
2. `test_is_where_not_has_specificity_rules`
3. `test_is_where_not_matching`
4. `test_nth_child_and_nth_last_child_of_selector`
5. `test_css_nesting_desugar_explicit_and_implicit`
6. `test_css_nesting_with_at_media_bubbling`
7. `test_css_math_calc_min_max_clamp_mixed_units`
8. `test_css_math_divide_by_zero_guard`
9. `test_custom_property_var_nested_fallback_and_inheritance`
10. `test_custom_property_cycle_detection`
11. `test_at_property_typed_validation_and_non_inheritance`
12. `test_media_and_supports_evaluator`
