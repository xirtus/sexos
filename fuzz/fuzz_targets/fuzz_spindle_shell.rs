// SPDX-License-Identifier: GPL-3.0-only
#![no_main]

use libfuzzer_sys::fuzz_target;
use spindle_shell::editor::check_syntax;
use spindle_shell::parser::parse;
use spindle_shell::{help_flags_to_completions, parse_help_flags, Engine, MemHost};

fuzz_target!(|data: &[u8]| {
    if data.is_empty() || data.len() > 16_384 {
        return;
    }

    let Ok(text) = core::str::from_utf8(data) else {
        return;
    };

    // 1. Command & pipeline parser + inline syntax checker consistency.
    let parsed = parse(text);
    let diag = check_syntax(text);
    if text.trim().is_empty() {
        assert!(diag.is_none(), "blank input must not produce a syntax diagnostic");
    } else if parsed.is_ok() {
        assert!(
            diag.is_none(),
            "successfully parsed input must not produce a syntax diagnostic"
        );
    } else {
        assert!(
            diag.is_some(),
            "parse error on non-blank input must produce a syntax diagnostic"
        );
    }

    // 2. Startup configuration (`spindle.rc`) loader must never panic or leave
    //    the engine waiting on an external command or job.
    let mut engine = Engine::new();
    engine.set_last_exit(42);
    let mut host = MemHost::new();
    let report = engine.load_rc(text, &mut host);
    assert!(
        !engine.is_waiting(),
        "Engine::load_rc must never leave pending external/job state"
    );
    assert_eq!(
        engine.last_exit(),
        42,
        "Engine::load_rc must preserve prior last_exit status"
    );
    let _ = (report.applied, report.errors.len());

    // 3. `--help` flag parser + completion conversion invariants.
    let flags = parse_help_flags(text);
    for f in &flags {
        assert!(
            f.short.is_some() || f.long.is_some(),
            "HelpFlag must have at least a short or long flag"
        );
    }
    let _ = help_flags_to_completions(&flags, "--", 0..2);
    let _ = help_flags_to_completions(&flags, "-", 0..1);

    // 4. Syntax highlighting must cover valid byte ranges inside `text`.
    for (range, _style) in engine.highlight(text) {
        assert!(range.start <= range.end && range.end <= text.len());
    }
});
