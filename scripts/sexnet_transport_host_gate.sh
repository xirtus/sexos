#!/usr/bin/env bash
# Actual protocol engine + raw independent peer. No NIC or authority proof.
set -euo pipefail
ROOT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
TEST_DIR="$(mktemp -d "${TMPDIR:-/tmp}/sexnet-transport.XXXXXX")"
trap 'rm -rf "$TEST_DIR"' EXIT
PACKAGE_DIR="$TEST_DIR/crates/sex-net"
python3 - "$ROOT_DIR" "$PACKAGE_DIR" <<'PY'
from pathlib import Path
import shutil,sys
root,out=map(Path,sys.argv[1:]);out.mkdir(parents=True);shutil.copytree(root/'crates/sex-net/src',out/'src');shutil.copyfile(root/'Cargo.lock',out/'Cargo.lock')
shutil.copytree(root/'crates/sex-net-config',out.parent/'sex-net-config')
# Only isolate workspace discovery; production package/dependencies/source intact,
# including the workspace's vendored smoltcp patch.
(out/'Cargo.toml').write_text((root/'crates/sex-net/Cargo.toml').read_text()+'\n[workspace]\n'+f"\n[patch.crates-io]\nsmoltcp = {{ path = \"{root/'vendor/smoltcp-0.14.0'}\" }}\n")
PY
cargo metadata --manifest-path "$PACKAGE_DIR/Cargo.toml" --offline --format-version 1 > "$PACKAGE_DIR/metadata.json"
python3 - "$ROOT_DIR" "$PACKAGE_DIR" <<'PY'
from pathlib import Path
import json,sys,tomllib,hashlib
root,out=map(Path,sys.argv[1:]);production=tomllib.loads((root/'Cargo.lock').read_text());isolated=tomllib.loads((out/'Cargo.lock').read_text())
expected={(p['name'],p['version']):(p.get('source'),p.get('checksum'))for p in production['package']}
for package in isolated['package']:
 key=package['name'],package['version'];assert key in expected,key
 assert expected[key]==(package.get('source'),package.get('checksum')),key
for p in(root/'crates/sex-net/src').rglob('*.rs'):
 assert p.read_bytes()==(out/'src'/p.relative_to(root/'crates/sex-net/src')).read_bytes(),p
for p in(root/'crates/sex-net-config').rglob('*'):
 if p.is_file():assert p.read_bytes()==(out.parent/'sex-net-config'/p.relative_to(root/'crates/sex-net-config')).read_bytes(),p
meta=json.loads((out/'metadata.json').read_text());packages={p['id']:p for p in meta['packages']}
stack=[n for n in meta['resolve']['nodes']if packages[n['id']]['name']=='smoltcp'];assert len(stack)==1
assert packages[stack[0]['id']]['version']=='0.14.0'
# alloc: the open-internet flows are made as programs ask for them (sexnet's heap grows).
# proto-ipv6 and SLAAC for the open side; three addresses: IPv4, link-local and global IPv6.
assert set(stack[0]['features'])=={'alloc','assembler-max-segment-count-32','iface-max-addr-count-3','medium-ethernet','proto-dhcpv4','proto-ipv4','proto-ipv6','proto-ipv6-slaac','socket','socket-dhcpv4','socket-tcp','socket-udp'},stack[0]['features']
assert not any(p['name']=='libc'for p in meta['packages'])
print('[sexnet.transport.dependencies] exact_production_lock_versions_checksums=1 smoltcp=0.14.0 std=0 alloc=1 host_adapters=0')
PY
HOST_TARGET="$(rustc -vV | sed -n 's/^host: //p')"
CARGO_TARGET_DIR="$TEST_DIR/target" cargo test --manifest-path "$PACKAGE_DIR/Cargo.toml" --target "$HOST_TARGET" --locked --offline --lib
# The dependency check and test compilation never update the production lock.
rustc --edition=2021 --test "$PACKAGE_DIR/../sex-net-config/src/lib.rs" -o "$TEST_DIR/config-tests"
"$TEST_DIR/config-tests"
echo '[sexnet.transport.host] PASS scope=actual_protocol_engine_with_raw_frame_clock_peer_not_live_nic_authority_or_hostile_containment'
