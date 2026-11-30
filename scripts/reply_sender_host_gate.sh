#!/usr/bin/env bash
# Calls, answers and kernel events over a domain's inbox: the production
# kernel/src/ipc/mailbox.rs and kernel/src/ipc_v2/inbox.rs on the host, the shape of
# the listen return, and compiled controls that must fail.
set -euo pipefail
ROOT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
TEST_DIR="$(mktemp -d "${TMPDIR:-/tmp}/sexos-reply-sender.XXXXXX")"
trap 'rm -rf "$TEST_DIR"' EXIT
rustc --edition=2021 --test "$ROOT_DIR/tests/mailbox_runtime.rs" -o "$TEST_DIR/tests"
"$TEST_DIR/tests"
python3 - "$ROOT_DIR" <<'PY'
from pathlib import Path
import sys
root=Path(sys.argv[1])
source=(root/'kernel/src/syscalls/mod.rs').read_text()
listen=source.split('28 => { // SYSCALL_PDX_LISTEN',1)[1].split('29 => if crate::ipc::reply(',1)[0]
assert 'crate::ipc::recv::take_event(pd)' in listen and 'return_event(regs, event)' in listen, 'listen no longer returns the inbox event'
shape=source.split('fn return_event(',1)[1].split('\n}\n',1)[0]
assert 'regs.rsi = event[1]' in shape and 'regs.rdi = event[5]' in shape and shape.rstrip().endswith('event[0]'), 'listen loses the sender domain or task'
mailbox=(root/'kernel/src/ipc/mailbox.rs').read_text()
assert '[1, me.id as u64, value, 0, 0, task as u64]' in mailbox, 'an answer must carry the answering domain and task'
print('[gate.reply_sender.listen] PASS source_register_tuple_with_actual_task')
PY
rustc --edition=2021 -O --test "$ROOT_DIR/tests/ipc_v2_inbox.rs" -o "$TEST_DIR/inbox-tests"
"$TEST_DIR/inbox-tests" -q
# Compiled controls: each mutant breaks one guarantee; its named test must fail.
mutant() { # source old new test-file test
  rm -rf "$TEST_DIR/mutant"; mkdir -p "$TEST_DIR/mutant/kernel/src/ipc" "$TEST_DIR/mutant/kernel/src/ipc_v2" "$TEST_DIR/mutant/tests"
  cp "$ROOT_DIR/kernel/src/ipc/mailbox.rs" "$TEST_DIR/mutant/kernel/src/ipc/"
  cp "$ROOT_DIR/kernel/src/ipc_v2/inbox.rs" "$TEST_DIR/mutant/kernel/src/ipc_v2/"
  cp "$ROOT_DIR/tests/$4.rs" "$TEST_DIR/mutant/tests/"
  python3 - "$TEST_DIR/mutant/kernel/src/$1" "$2" "$3" <<'PY'
import sys
path,old,new=sys.argv[1:];source=open(path).read();assert source.count(old)==1,old
open(path,'w').write(source.replace(old,new))
PY
  rustc --edition=2021 --test "$TEST_DIR/mutant/tests/$4.rs" -o "$TEST_DIR/mutant-tests" 2>/dev/null
  set +e; timeout 120 "$TEST_DIR/mutant-tests" --exact "$5" > "$TEST_DIR/mutant.log" 2>&1; local status=$?; set -e
  if [[ "$status" != 101 ]]; then cat "$TEST_DIR/mutant.log"; echo "[gate.reply_sender.negative] FAIL $5 status=$status"; exit 1; fi
}
# An obligation that is never spent must fail exact-once.
mutant ipc_v2/inbox.rs '=> { entry.1 -= 1; entry.2 += 1; true }' '=> { entry.2 += 1; true }' ipc_v2_inbox each_accepted_call_permits_exactly_one_answer_to_its_caller
# An entry given away while its answer is still on its way must fail the reservation.
mutant ipc_v2/inbox.rs '=> { entry.1 -= 1; entry.2 += 1; true }' '=> { entry.1 -= 1; true }' ipc_v2_inbox an_answer_on_its_way_keeps_its_callers_entry
# An entry never released after delivery must fail reuse.
mutant ipc/mailbox.rs '    me.inbox.sent(target);
' '' mailbox_runtime an_answered_caller_frees_its_entry_for_the_next
# A call accepted while its receiver is down must fail the refusal.
mutant ipc_v2/inbox.rs 'if !open() || state.messages.len == MESSAGES { return false; }' 'if state.messages.len == MESSAGES { return false; }' ipc_v2_inbox a_refused_call_is_neither_queued_nor_owed
# An answer that found no room and is not owed again must fail the retry.
mutant ipc/mailbox.rs '{ me.inbox.refund(target); return false; }' '{ return false; }' mailbox_runtime back_to_back_answers_queue_in_order_and_a_full_queue_keeps_them_owed
# An answer stamped with the target instead of the sender must fail provenance.
mutant ipc/mailbox.rs '[1, me.id as u64, value, 0, 0, task as u64]' '[1, target as u64, value, 0, 0, task as u64]' mailbox_runtime a_call_is_one_event_stamped_with_the_real_sender_and_one_answer_owed
echo '[gate.reply_sender.negative] PASS mutants_rejected=6'
echo '[gate.reply_sender.result] PASS scope=production_mailbox_and_inbox_sender_retention_and_answer_obligations_not_hostile_containment'
