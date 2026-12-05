"""Compile actual Files policy bodies; this is not a live Files exploit test."""
from pathlib import Path
import re
import subprocess
import tempfile
import unittest

ROOT = Path(__file__).resolve().parents[2]


def function(source, name):
    matches = list(re.finditer(r'\bfn ' + re.escape(name) + r'\(', source))
    if len(matches) != 1:
        raise ValueError('missing/ambiguous production function: ' + name)
    start = source.rfind('\n', 0, matches[0].start()) + 1
    opening = source.index('{', matches[0].end())
    depth = 0
    for end in range(opening, len(source)):
        if source[end] == '{':
            depth += 1
        elif source[end] == '}':
            depth -= 1
            if depth == 0:
                return source[start:end + 1]
    raise ValueError('unterminated production function: ' + name)


def module(source, name):
    start = source.index('pub mod ' + name + ' {')
    depth = 0
    for end in range(source.index('{', start), len(source)):
        depth += (source[end] == '{') - (source[end] == '}')
        if depth == 0:
            return source[start:end + 1] + '\n'
    raise ValueError('unterminated production module: ' + name)


def constant(source, name):
    matches = re.findall(r'^(?:pub )?const ' + re.escape(name) + r':[^;]+;', source, re.M)
    if len(matches) != 1:
        raise ValueError('missing/ambiguous production constant: ' + name)
    return matches[0]


def harness(root):
    files = (root / 'servers/sexfiles/src/fs_service.rs').read_text()
    launch = (root / 'crates/sex-pdx/src/launch.rs').read_text()
    store = (root / 'crates/sex-pdx/src/program_store.rs').read_text()
    wire = (root / 'crates/sex-pdx/src/fs.rs').read_text()
    relay = (root / 'crates/sex-pdx/src/console_relay.rs').read_text()
    package = (root / 'crates/sex-pdx/src/package.rs').read_text()
    binding = re.findall(r'^struct Binding \{[^\n]+\}', files, re.M)
    if len(binding) != 1:
        raise ValueError('production Binding layout changed')
    return ('#![allow(dead_code)]\nmod sex_pdx {\n'
            + f'#[path="{root / "crates/sex-pdx/src/app_catalog.rs"}"] pub mod app_catalog;\n'
            + LIFECYCLE
            + 'pub mod fs { ' + constant(wire, 'PATH_BYTES') + constant(wire, 'ARGS_MAX') + module(wire, 'saving') + '}\n'
            + 'pub mod console_relay { ' + constant(relay, 'GRANT_TOKEN') + '}\n'
            + 'pub mod package { ' + constant(package, 'GRANT_TOKEN') + '}\n'
            + 'pub mod program_store { ' + constant(store, 'BIN') + constant(store, 'DATA') + constant(store, 'NAME_BYTES')
            + function(store, 'pack_name') + '}\n'
            + 'pub mod launch { ' + function(launch, 'bin_path') + function(launch, 'args_allowed') + '}\n}\n'
            + 'pub use sex_pdx::{package, program_store};\nuse sex_pdx::fs as w;\n'
            + constant(files, 'ROOT_MAX') + constant(files, 'PICKED_MAX') + binding[0] + '\n'
            + '\n'.join(function(files, name) for name in ('holds_launch', 'holds_packages', 'confine', 'program_prepare'))
            + f'\n#[path="{root / "servers/sexfiles/src/binding_journal.rs"}"] mod binding_journal;\n'
            + function(files, 'remove_grants') + function(files, 'restored_binding')
            + function(files, 'recover_binding') + function(files, 'program_status')
            + CASES)


LIFECYCLE = r'''pub mod app_lifecycle {
    use std::cell::Cell;
    pub const RETRY: u64 = 2;
    pub const LIVE: u64 = 5;
    pub struct Catalog { pub task_id: u32 }
    impl Catalog {
        pub fn is_subject(&self, target: u32, surface: u64, coordinator: u32) -> bool {
            target == 42 && surface == 359 && coordinator == 3
        }
    }
    thread_local! {
        pub static TASK: Cell<Result<u32, u64>> = const { Cell::new(Ok(801)) };
        pub static LIFE: Cell<Result<(), u64>> = const { Cell::new(Err(LIVE)) };
    }
    pub fn info(_: usize) -> Result<(), u64> { LIFE.get() }
    pub fn catalog(_: usize) -> Result<Catalog, u64> { TASK.get().map(|task_id| Catalog { task_id }) }
}
'''


CASES = r'''
fn binding(args: &[u8], picked: &[u8]) -> Binding {
    let mut b = Binding { task: 1, root: [0; ROOT_MAX], len: 10, system: false, args: [0; w::ARGS_MAX],
        args_len: args.len(), picked: [0; PICKED_MAX], picked_len: picked.len() };
    b.root[..10].copy_from_slice(b"/data/demo");
    b.args[..args.len()].copy_from_slice(args); b.picked[..picked.len()].copy_from_slice(picked); b
}
fn prepare(parent: &[u8], picked: &[u8], program: &[u8], args: &[u8]) -> Option<Vec<u8>> {
    let mut out = [0; w::PATH_BYTES];
    program_prepare(&binding(parent, picked), program, args, &mut out).map(|n| out[..n].to_vec())
}
#[test] fn restart_restores_only_the_live_subject_and_held_paths() {
    use binding_journal::{Page, Record};
    let mut page = Page::new();
    let live = |row, task| Ok(row == 42 && task == 801);
    assert!(recover_binding(&mut page, 42, live).unwrap().is_none());
    page.write(Record { target: 42, task: 801, system: false, root: b"/data/demo",
        args: b"+launch @/documents @/home/private", picked: b"@/media/stick @/chosen @/media-other" });
    assert!(page.read(43).is_none());
    let restored = recover_binding(&mut page, 42, live).unwrap().unwrap();
    assert_eq!(restored.task, 801);
    assert!(!restored.system);
    assert!(holds_launch(&restored));
    assert!(!holds_packages(&restored));
    let mut out = [0; w::PATH_BYTES];
    for path in [b"@/documents/file".as_slice(), b"@/chosen", b"@/media-other", b"notes.txt"] {
        assert!(confine(&restored, path, &mut out).is_some());
    }
    for path in [b"@/home/private".as_slice(), b"@/media/stick", b"@/other"] {
        assert!(confine(&restored, path, &mut out).is_none());
    }
    page.clear();
    assert!(recover_binding(&mut page, 42, live).unwrap().is_none());
}
#[test] fn replacement_preserves_system_origin_and_drops_old_grants() {
    use binding_journal::{Page, Record};
    let mut page = Page::new();
    for (task, system, args) in [(1, true, b"@/".as_slice()), (2, false, b"")] {
        page.write(Record { target: 42, task, system, root: b"/data/tether", args, picked: b"" });
        let b = recover_binding(&mut page, 42, |_, t| Ok(t == task)).unwrap().unwrap();
        assert_eq!(b.system, system);
        assert_eq!(confine(&b, b"@/bin/demo", &mut [0; w::PATH_BYTES]).is_some(), system);
    }
    page.wipe();
    assert!(page.read(42).is_none());
}
#[test] fn temporary_lifecycle_failure_retains_the_record_until_the_subject_is_known() {
    use binding_journal::{Page, Record};
    use sex_pdx::app_lifecycle::{RETRY, LIVE, TASK, LIFE};
    for (task, running, expected) in [(801, true, true), (802, true, false), (801, false, false)] {
        let mut page = Page::new();
        page.write(Record { target: 42, task: 801, system: false, root: b"/data/demo",
            args: b"@/chosen", picked: b"" });
        // Busy liveness snapshot, then busy identity snapshot: neither publishes or clears.
        for (info, catalog) in [(Err(RETRY), Ok(801)), (Err(LIVE), Err(RETRY))] {
            LIFE.set(info);
            TASK.set(catalog);
            assert!(matches!(recover_binding(&mut page, 42, program_status), Err(RETRY)));
        }
        LIFE.set(if running { Err(LIVE) } else { Ok(()) });
        TASK.set(Ok(task));
        let restored = recover_binding(&mut page, 42, program_status).unwrap();
        assert_eq!(restored.is_some(), expected);
        assert_eq!(page.read(42).is_some(), expected);
    }
}
#[test] fn ordinary_ungranted_launch_remains_allowed() {
    assert_eq!(prepare(b"", b"", b"/bin/term", b"hello world"), Some(b"/bin/term".to_vec()));
}
#[test] fn unheld_relay_grant_is_refused() {
    for args in [b"+launch".as_slice(), b"x +launch y", b"  +launch  "] {
        assert_eq!(prepare(b"", b"", b"/bin/term", args), None);
    }
}
#[test] fn holder_can_delegate_relay_with_identical_tokenization() {
    for parent in [b"+launch".as_slice(), b"ordinary   +launch more"] {
        assert!(prepare(parent, b"", b"/bin/term", b"x +launch y").is_some());
    }
    for parent in [b"foo+launch".as_slice(), b"+launchX", b"+launch\t"] {
        assert!(!holds_launch(&binding(parent, b"")));
        assert_eq!(prepare(parent, b"", b"/bin/term", b"+launch"), None);
    }
}
#[test] fn lookalikes_do_not_create_relay_authority() {
    for args in [b"foo+launch".as_slice(), b"+launchX", b"+launch\t"] {
        assert!(prepare(b"", b"", b"/bin/term", args).is_some());
        assert!(!holds_launch(&binding(args, b"")));
    }
}
#[test] fn packages_and_root_paths_keep_their_existing_checks() {
    assert_eq!(prepare(b"+launch", b"", b"/bin/term", b"+launch +packages"), None);
    assert_eq!(prepare(b"+launch", b"", b"/bin/term", b"+launch @/"), None);
    assert_eq!(prepare(b"@/allowed", b"", b"/bin/term", b"@/"), None);
    assert_eq!(prepare(b"", b"", b"/bin/term", b"@/secret"), None);
    assert!(prepare(b"+launch +packages @/", b"", b"/bin/term", b"+launch +packages @/secret").is_some());
}
#[test] fn held_paths_remain_bounded_and_delegable() {
    assert!(prepare(b"@/shared/item", b"", b"/bin/term", b"@/shared/item").is_some());
    assert_eq!(prepare(b"@/shared/item", b"", b"/bin/term", b"@/shared/itemx"), None);
    assert!(prepare(b"", b"@/picked", b"/bin/term", b"@/picked/file").is_some());
    assert_eq!(prepare(b"@/", b"", b"/bin/term", b"@/shared/../secret"), None);
}
#[test] fn a_given_file_may_be_replaced_through_its_saving_name_only() {
    let confined = |args: &[u8], picked: &[u8], path: &[u8]| { let mut out = [0; w::PATH_BYTES]; confine(&binding(args, picked), path, &mut out).map(|n| out[..n].to_vec()) };
    assert_eq!(confined(b"", b"@/home/a/doc.txt", b"@/home/a/.doc.txt.saving"), Some(b"/home/a/.doc.txt.saving".to_vec()));
    assert_eq!(confined(b"@/home/a/doc.txt", b"", b"@/home/a/.doc.txt.saving"), Some(b"/home/a/.doc.txt.saving".to_vec()));
    for path in [b"@/home/a/.other.saving".as_slice(), b"@/home/a/.doc.txt", b"@/home/.doc.txt.saving", b"@/home/a/x"] {
        assert_eq!(confined(b"", b"@/home/a/doc.txt", path), None);
    }
}
#[test] fn program_path_checks_remain_unchanged() {
    assert_eq!(prepare(b"@/tools", b"", b"@/tools/helper", b""), Some(b"/tools/helper".to_vec()));
    assert_eq!(prepare(b"", b"", b"@/tools/helper", b""), None);
    for path in [b"/etc/secret".as_slice(), b"/bin/../term", b"/bin/a b"] {
        assert_eq!(prepare(b"+launch", b"", path, b"+launch"), None);
    }
}
'''


class RelayGrantPolicy(unittest.TestCase):
    def test_actual_production_policy_functions(self):
        with tempfile.TemporaryDirectory(prefix='sexos-relay-policy-') as directory:
            root = Path(directory)
            source, binary = root / 'policy.rs', root / 'policy-tests'
            source.write_text(harness(ROOT))
            compiled = subprocess.run(['rustc', '--edition=2021', '--test', str(source), '-o', str(binary)],
                                      capture_output=True, text=True)
            self.assertEqual(compiled.returncode, 0, compiled.stderr)
            checked = subprocess.run([str(binary)], capture_output=True, text=True)
            self.assertEqual(checked.returncode, 0, checked.stdout + checked.stderr)


if __name__ == '__main__':
    unittest.main()
