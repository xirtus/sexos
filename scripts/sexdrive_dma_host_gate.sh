#!/usr/bin/env bash
# Production userland DMA lifetime and extracted driver peer-check tests.
set -euo pipefail
ROOT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
TEST_DIR="$(mktemp -d "${TMPDIR:-/tmp}/sexdrive-dma.XXXXXX")"
trap 'rm -rf "$TEST_DIR"' EXIT
python3 - "$ROOT_DIR" "$TEST_DIR/block_view.rs" "$TEST_DIR/read_path.rs" <<'PY'
from pathlib import Path
import sys
source = (Path(sys.argv[1]) / 'apps/sexdrive/src/main.rs').read_text()
start = source.index('fn block_buffer_view(')
end = source.index('\nfn ', start + 1)
Path(sys.argv[2]).write_text(source[start:end])
parts = []
for name in ['disk_sectors','device_sectors','place','cmd_run','loan_cmd_run','note_mdts_split','prp2_for','prp2_for_loan','block_loan','end_block_loan','nvme_wait_completion', 'give_up_if_stuck', 'stop_uncertain_io', 'prepare_bounce', 'nvme_read_into_bounce', 'typed_read_handoff', 'nvme_read_into_mapped_va', 'nvme_batch', 'batch_lease', 'batch_command', 'prp2_in_slot', 'nvme_wait_batch', 'io_qdepth', 'bounce_count', 'prp_slot_count', 'nvme_write_one_block', 'nvme_flush', 'write_guard_allows']:
    start = source.index('fn ' + name + '(')
    end = source.index('\nfn ', start + 1)
    parts.append(source[start:end])
assert 'BLOCK_READ => typed_read_handoff(offset,size,_buf_cap,block_view),' in source
assert 'bad_len_phase_b' not in source
assert 'mod completion_wait;'in source
assert 'sex_pdx::sys_wait_self_ticks(1)'in source
for name in ('nvme_read_into_bounce','nvme_read_into_mapped_va','nvme_write_one_block','nvme_flush'):
 a=source.index('fn '+name+'(');b=source.index('\nfn ',a+1);body=source[a:b]
 assert body.count('nvme_wait_completion(')==1,name
 assert '1_000_000'not in body,name
scheduler=(Path(sys.argv[1])/'kernel/src/scheduler.rs').read_text()
inventory=scheduler[scheduler.index('pub fn seal_self_wait_inventory()'):scheduler.index('pub fn bootstrap_enqueue_all_domains')]
assert 'pd.main_task.load(Ordering::Acquire)'in inventory and 'SELF_WAIT_TASKS.register(count,task)'in inventory
assert 'if !SELF_WAIT_TASKS.contains(task)'in scheduler and 'pd.main_task.load(Ordering::Acquire)!=task'in scheduler
assert 'crate::scheduler::seal_self_wait_inventory();'in (Path(sys.argv[1])/'kernel/src/init.rs').read_text()
lens=(Path(sys.argv[1])/'apps/sexdrive/src/lens.rs').read_text().replace('pub ','')
Path(sys.argv[3]).write_text(lens+'\n'+'\n'.join(parts))
PY
SEXDRIVE_BLOCK_VIEW_SOURCE="$TEST_DIR/block_view.rs" SEXDRIVE_READ_PATH_SOURCE="$TEST_DIR/read_path.rs" rustc --edition=2021 --test \
  "$ROOT_DIR/tests/sexdrive_dma_transfer.rs" -o "$TEST_DIR/tests"
"$TEST_DIR/tests" --nocapture
rustc --edition=2021 --test "$ROOT_DIR/tests/sexdrive_completion_wait.rs" -o "$TEST_DIR/completion-tests"
rustc --edition=2021 --test "$ROOT_DIR/tests/sexdrive_controller_ready.rs" -o "$TEST_DIR/ready-tests"
rustc --edition=2021 --test "$ROOT_DIR/tests/sexdrive_apst.rs" -o "$TEST_DIR/apst-tests"
"$TEST_DIR/apst-tests"
rustc --edition=2021 --test "$ROOT_DIR/tests/sexdrive_identify.rs" -o "$TEST_DIR/identify-tests"
"$TEST_DIR/identify-tests"
rustc --edition=2021 --test "$ROOT_DIR/tests/sexdrive_ioq.rs" -o "$TEST_DIR/ioq-tests"
"$TEST_DIR/ioq-tests"
"$TEST_DIR/ready-tests"
"$TEST_DIR/completion-tests"
echo '[gate.sexdrive_dma_host.result] PASS scope=production_lifetime_peer_check_not_device_DMA_containment'
python3 - "$ROOT_DIR" "$TEST_DIR/service.rs" "$TEST_DIR/service_abi.rs" <<'PY'
from pathlib import Path
import re,sys
s=(Path(sys.argv[1])/'apps/sexdrive/src/main.rs').read_text();parts=[]
for name in ['service_next_request','fill_initial_frame','device_sleep']:
 a=s.index('fn '+name+'(');i=s.index('{',a)+1;depth=1
 while depth:depth+=(s[i]=='{')-(s[i]=='}');i+=1
 parts.append(s[a:i])
entry=s[s.index('pub extern "C" fn _start()'):]
assert entry.index('fill_initial_frame(shared_addr);')<entry.index('pdx_call(SLOT_SHELL, OP_SHELL_BIND_BUFFER, shared_addr, 0, 0);')
assert 'let mut next: Option<sex_pdx::PdxMessage> = None;' in entry and 'loop { service_next_request(&mut next); }' in entry
assert 'pdx_try_listen_raw'not in s and '0..2_000_000'not in entry
Path(sys.argv[2]).write_text('\n'.join(parts))
abi=(Path(sys.argv[1])/'crates/sex-pdx/src/lib.rs').read_text()
names=['BLOCK_READ','BLOCK_WRITE','BLOCK_SYNC','BLOCK_CAPACITY','BLOCK_RAW_READ','BLOCK_RAW_WRITE','BLOCK_LAYOUT','BLOCK_READ_DEVICE','BLOCK_SHUTDOWN','BLOCK_MAX_XFER','BLOCK_MAX_RUN','BLOCK_SECTOR_SIZE','BLOCK_ERR_BAD_LEN','BLOCK_ERR_NO_DEVICE','BLOCK_ERR_BAD_CMD','SLOT_BLOCK_BUFFER']
constants=[]
for name in names:
 match=re.search(r'pub const '+name+r'\s*:\s*u64\s*=\s*[^;]+;',abi)
 assert match,name
 constants.append(match.group())
Path(sys.argv[3]).write_text('\n'.join(constants)+'\n'+(Path(sys.argv[1])/'apps/sexdrive/src/lens.rs').read_text().replace('pub ',''))
PY
SEXDRIVE_SERVICE_SOURCE="$TEST_DIR/service.rs" SEXDRIVE_SERVICE_ABI_SOURCE="$TEST_DIR/service_abi.rs" rustc --edition=2021 --test "$ROOT_DIR/tests/sexdrive_service_loop.rs" -o "$TEST_DIR/service"
"$TEST_DIR/service" --test-threads=1
echo '[gate.sexdrive_service.result] PASS scope=actual_dispatch_with_mock_IPC_and_device_not_kernel_wake_proof'
