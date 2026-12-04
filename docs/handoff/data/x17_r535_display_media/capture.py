#!/usr/bin/env python3
"""Run one x17 oracle profile and save private, hash-addressed evidence."""
import argparse
import hashlib
import json
import os
from pathlib import Path
import re
import select
import struct
import shlex
import shutil
import subprocess
import sys
import time
import wave

BDF = "0000:01:00.0"
HDA = "0000:01:00.1"
PCI = Path("/sys/bus/pci/devices")
DRM = Path("/sys/class/drm")
TRACE = Path("/sys/kernel/tracing")
BOOT = Path("/proc/sys/kernel/random/boot_id")
RPC = Path("/sys/kernel/debug/nouveau_r535_boot_v5")
HERE = Path(__file__).resolve().parent


def digest(path):
    with path.open("rb") as file:
        result = hashlib.sha256()
        for block in iter(lambda: file.read(1024 * 1024), b""):
            result.update(block)
        return result.hexdigest()


class Receipt:
    def __init__(self, args):
        self.args = args
        self.boot = BOOT.read_text().strip()
        self.root = args.out.resolve()
        self.root.mkdir(mode=0o700)
        self.trace_started = False
        self.write("identity.json", json.dumps({
            "schema": 1, "boot_id": self.boot, "profile": args.profile,
            "bdf": BDF, "hda": HDA, "uname": list(os.uname()),
            "script_sha256": digest(Path(__file__)),
            "patch_sha256": digest(HERE / "trace-v6.13.8.patch"),
            "argv": sys.argv,
        }, indent=2) + "\n")

    def write(self, name, value):
        (self.root / name).write_text(value)

    def command(self, name, argv, limit=15):
        argv = [str(arg) for arg in argv]
        self.write(name + ".command", shlex.join(argv) + "\n")
        exe = shutil.which(argv[0])
        if exe:
            self.write(name + ".tool", f"{digest(Path(exe))}  {exe}\n")
        with (self.root / (name + ".log")).open("wb") as log:
            try:
                proc = subprocess.run(argv, stdout=log, stderr=subprocess.STDOUT,
                                      timeout=limit, check=False)
                rc = proc.returncode
            except FileNotFoundError:
                rc = 127
            except subprocess.TimeoutExpired:
                rc = 124
        self.write(name + ".exit", f"{rc}\n")
        return rc

    def snapshot(self, name, source):
        try:
            (self.root / name).write_bytes(Path(source).read_bytes())
        except OSError as error:
            self.write(name + ".unobserved", str(error) + "\n")

    def marker(self, phase):
        with (TRACE / "trace_marker").open("w") as marker:
            marker.write(f"X17_PHASE {self.boot} {phase}\n")

    def rpc(self, phase):
        name = phase + ".r535-rpc.private"
        self.snapshot(name, RPC)
        path = self.root / name
        if path.exists():
            raw = path.read_bytes()
            if len(raw) < 24:
                self.write(phase + ".r535-rpc.counters", "invalid header\n")
                return
            magic, cap, used, dropped, truncated = struct.unpack_from("<8s4I", raw)
            if magic != b"R535V5\0\0" or used > cap or used != len(raw) - 24:
                self.write(phase + ".r535-rpc.counters", "invalid header\n")
                return
            self.write(phase + ".r535-rpc.counters", json.dumps({
                "capacity": cap, "used": used, "dropped": dropped, "truncated": truncated,
            }) + "\n")

    def trace(self, finish):
        if finish == "before":
            self.trace_started = True
            for key in ("buffer_size_kb", "trace_clock", "current_tracer", "trace_options"):
                self.snapshot(key, TRACE / key)
        else:
            # The profiles use a dedicated boot trace. Stop the writer before
            # sampling counters and exporting, so both describe the same ring.
            (TRACE / "tracing_on").write_text("0\n")
        for stat in sorted(TRACE.glob("per_cpu/cpu*/stats")):
            self.snapshot(f"{finish}.{stat.parent.name}.stats", stat)
        if finish == "after":
            self.snapshot("ftrace.txt", TRACE / "trace")

    def manifest(self):
        self.write("SHA256SUMS", "".join(
            f"{digest(path)}  {path.name}\n" for path in sorted(self.root.iterdir())
            if path.name != "SHA256SUMS" and path.is_file()
        ))


def confirm(prompt):
    print(prompt, flush=True)
    if not select.select([sys.stdin], [], [], 30)[0]:
        return "unobserved"
    return sys.stdin.readline().strip() or "unobserved"


def pci_identity():
    dev = PCI / BDF
    if ((dev / "vendor").read_text().strip(), (dev / "device").read_text().strip()) != (
        "0x10de", "0x24dd"
    ):
        raise ValueError("expected x17 10de:24dd at " + BDF)
    return (dev / "driver").resolve(strict=True).name


def preflight(receipt, expected):
    driver = pci_identity()
    receipt.write("driver.txt", driver + "\n")
    if driver != expected:
        raise ValueError(f"expected {expected}, got {driver}")
    if sorted(p.name for p in Path("/sys/bus/pci/drivers", driver).glob("????:??:??.?")) != [BDF]:
        raise ValueError("expected one bound GPU for unambiguous trace attribution")
    receipt.command("lspci", ["lspci", "-nnvv", "-d", "10de:"])
    receipt.command("modinfo", ["modinfo", driver])
    module = subprocess.check_output(["modinfo", "-n", driver], text=True, timeout=5).strip()
    receipt.write("module.sha256", f"{digest(Path(module))}  {module}\n")
    if expected == "nouveau":
        if not re.fullmatch(r"6\.13\.8(?:[-.+].*)?", os.uname().release):
            raise ValueError("pinned Nouveau kernel release must be 6.13.8")
        firmware = receipt.args.firmware
        expected = Path("/lib/firmware/nvidia/ga104/gsp")
        if firmware.parent != expected or not re.fullmatch(
            r"gsp-535\.113\.01\.bin(?:\.zst|\.xz)?", firmware.name
        ):
            raise ValueError("expected the installed GA104 GSP 535.113.01 image path")
        for stem in ("gsp", "bootloader", "booter_load", "booter_unload"):
            files = sorted(expected.glob(stem + "-535.113.01.bin*"))
            if len(files) != 1:
                raise ValueError("expected one installed image for " + stem)
            receipt.write(stem + ".sha256", f"{digest(files[0])}  {files[0]}\n")
        receipt.snapshot("nouveau.srcversion", "/sys/module/nouveau/srcversion")
        if receipt.args.profile != "media-nouveau" and (
            (TRACE / "tracing_on").read_text().strip() != "1" or
            "[mono]" not in (TRACE / "trace_clock").read_text()
        ):
            raise ValueError("enable the dedicated monotonic capture trace before Nouveau probe")


def audio(receipt, eld_dir):
    pcm = receipt.args.pcm
    if pcm is None:
        return "unobserved"
    match = re.fullmatch(r"hw:(\d+),(\d+)", pcm)
    if not match:
        raise ValueError("PCM must be a numeric hw:CARD,DEV endpoint")
    card, dev = match.groups()
    snd = Path(f"/sys/class/sound/pcmC{card}D{dev}p").resolve(strict=True)
    if HDA not in snd.parts:
        raise ValueError("PCM does not belong to GPU HDA function")
    with wave.open(str(receipt.root / "tone.wav"), "wb") as tone:
        tone.setparams((2, 2, 48000, 0, "NONE", "not compressed"))
        samples = bytearray()
        for i in range(72000):
            amplitude = min(i, 72000 - i, 480)
            value = (abs((i % 96) - 48) - 24) * amplitude // 8
            samples.extend(value.to_bytes(2, "little", signed=True) * 2)
        tone.writeframes(samples)
    receipt.command("alsa-pcm-list", ["aplay", "-l"])
    snapshot_eld(receipt, "playing-before", eld_dir)
    receipt.command("eld-pcm", ["amixer", "-c", card, "cget", f"iface=PCM,name=ELD,device={dev}"])
    receipt.marker("audio")
    rc = receipt.command("audio", ["aplay", "-v", "-D", pcm, receipt.root / "tone.wav"], 8)
    snapshot_eld(receipt, "playing-after", eld_dir)
    return "audible" if rc == 0 and confirm("Heard the tone on the LG? Type yes.") == "yes" else "unobserved"


def snapshot_eld(receipt, phase, eld_dir):
    for eld in sorted(eld_dir.glob("eld#*")):
        receipt.snapshot(phase + "." + eld.name, eld)


def crc(receipt, phase, log, card_name):
    if not receipt.args.crc:
        return
    crtc = re.search(r"^CRTC id=(\d+) index=(\d+)$", log.read_text(), re.M)
    if crtc is None or int(crtc[1]) != receipt.args.crtc:
        raise ValueError("missing matching DRM CRTC index in fixture receipt")
    crc_dir = Path("/sys/kernel/debug/dri") / card_name.removeprefix("card") / f"crtc-{crtc[2]}" / "crc"
    enabled = False
    try:
        (crc_dir / "control").write_text("auto\n")
        enabled = True
        receipt.command(phase + ".crc", ["head", "-n", "3", crc_dir / "data"], 4)
    except OSError as error:
        receipt.write(phase + ".crc.unobserved", str(error) + "\n")
    finally:
        if enabled:
            (crc_dir / "control").write_text("none\n")


def wait_for_line(log, phase, proc):
    deadline = time.monotonic() + 10
    while time.monotonic() < deadline:
        if phase in log.read_text(errors="replace").splitlines():
            return
        if proc.poll() is not None:
            break
        time.sleep(0.05)
    raise ValueError(f"fixture stopped or timed out waiting for {phase}")


def connector_state(receipt, name, connector, eld_dir):
    receipt.snapshot(name + ".status", connector / "status")
    receipt.snapshot(name + ".edid.private", connector / "edid")
    snapshot_eld(receipt, name, eld_dir)


def wait_state(connector, state):
    deadline = time.monotonic() + 30
    while time.monotonic() < deadline:
        if (connector / "status").read_text().strip() == state:
            return True
        time.sleep(0.1)
    return False


def display(receipt):
    args = receipt.args
    card = args.card
    if not re.fullmatch(r"/dev/dri/card\d+", card):
        raise ValueError("use a primary DRM card device")
    card_name = Path(card).name
    if (DRM / card_name / "device").resolve(strict=True) != (PCI / BDF).resolve():
        raise ValueError("DRM card does not belong to the x17 GPU")
    if not re.fullmatch(r"HDMI-A-\d+", args.connector):
        raise ValueError("use a DRM HDMI-A connector name")
    connector = DRM / (card_name + "-" + args.connector)
    if int((connector / "connector_id").read_text()) != args.connector_id:
        raise ValueError("DRM connector ID does not match the named HDMI connector")
    eld_dir = Path("/proc/asound") / ("card" + args.pcm.split(":")[1].split(",")[0]) if (
        args.pcm and re.fullmatch(r"hw:\d+,\d+", args.pcm)
    ) else Path("/proc/asound/__unobserved__")
    preflight(receipt, "nouveau")
    receipt.trace("before")
    connector_state(receipt, "idle", connector, eld_dir)
    receipt.rpc("idle")
    if (connector / "status").read_text().strip() != "connected":
        raise ValueError("SKIP_NO_SINK")
    if digest(connector / "edid") != args.edid_sha256:
        raise ValueError("powered sink EDID differs from expected LG")
    argv = [str(args.fixture.resolve()), card, str(args.connector_id), str(args.crtc), str(args.plane)]
    receipt.write("scale.command", shlex.join(argv) + "\n")
    receipt.write("scale.tool", digest(args.fixture) + "\n")
    receipt.marker("first")
    log = receipt.root / "scale.log"
    observations = {}
    with log.open("wb") as output, subprocess.Popen(
        argv, stdin=subprocess.PIPE, stdout=output, stderr=subprocess.STDOUT
    ) as proc:
        try:
            wait_for_line(log, "FIRST", proc)
            receipt.rpc("first")
            receipt.marker("first_observe")
            crc(receipt, "first", log, card_name)
            observations["first"] = confirm(
                "If orange and the LG reports 3840x2160 at 60 Hz, type orange-2160p60."
            )
            receipt.marker("flip2")
            proc.stdin.write(b"B")
            proc.stdin.flush()
            wait_for_line(log, "SECOND", proc)
            receipt.marker("flip2_observe")
            crc(receipt, "flip2", log, card_name)
            observations["flip2"] = confirm("If the LG changed to the blue checkerboard, type blue.")
            observations["audio"] = audio(receipt, eld_dir)
            if args.hotplug:
                receipt.marker("hotplug")
                print("Unplug this HDMI cable within 30 seconds and hold it out.", flush=True)
                if wait_state(connector, "disconnected"):
                    connector_state(receipt, "unplug", connector, eld_dir)
                    print("Reconnect the same powered LG within 30 seconds.", flush=True)
                    if wait_state(connector, "connected"):
                        connector_state(receipt, "replug", connector, eld_dir)
                        observations["replug"] = confirm(
                            "If blue scanout returned on the LG, type blue."
                        )
        finally:
            receipt.write("visible.json", json.dumps(observations, indent=2) + "\n")
            if proc.poll() is None:
                receipt.marker("disable")
                try:
                    proc.stdin.write(b"Q")
                    proc.stdin.flush()
                except BrokenPipeError:
                    pass
            try:
                rc = proc.wait(timeout=8)
            except subprocess.TimeoutExpired:
                proc.kill()
                rc = proc.wait()
            receipt.write("scale.exit", f"{rc}\n")
    connector_state(receipt, "disabled", connector, eld_dir)
    receipt.rpc("disabled")
    if rc:
        raise ValueError(f"display fixture exit {rc}")


def media(receipt, proprietary):
    preflight(receipt, "nvidia" if proprietary else "nouveau")
    for name, argv in (
        ("ffmpeg-version", ["ffmpeg", "-version"]),
        ("decoders", ["ffmpeg", "-decoders"]),
        ("encoders", ["ffmpeg", "-encoders"]),
        ("hwaccels", ["ffmpeg", "-hwaccels"]),
    ):
        receipt.command(name, argv)
    if not proprietary:
        render = receipt.args.render
        if not re.fullmatch(r"/dev/dri/renderD\d+", render) or (
            DRM / Path(render).name / "device"
        ).resolve(strict=True) != (PCI / BDF).resolve():
            raise ValueError("render node must belong to the x17 GPU")
        receipt.command("vainfo", ["vainfo", "--display", "drm", "--device", render])
        receipt.write("media-status", "CAPABILITY_ONLY_NOUVEAU_NO_PINNED_CODEC_PRODUCER\n")
        return
    if receipt.command("nv-gpu", ["nvidia-smi", "--query-gpu=index,pci.bus_id,driver_version",
                                  "--format=csv,noheader"]) != 0:
        raise ValueError("nvidia-smi inventory failed")
    rows = (receipt.root / "nv-gpu.log").read_text().strip().splitlines()
    if len(rows) != 1 or not re.fullmatch(r"0,\s*00000000:01:00\.0,\s*535\.113\.01", rows[0], re.I):
        raise ValueError("requires exactly one proprietary GPU, the x17 on 535.113.01")
    caps_status = receipt.command("codec-caps", [receipt.args.caps.resolve()])
    # Fixed 8-frame source independent of external assets. The pinned FFmpeg
    # build and output hashes determine repeatability across codec versions.
    raw = receipt.root / "fixture.yuv"
    raw.write_bytes(b"".join(
        bytes((16 + (x + y + 11 * frame) % 220) for y in range(240) for x in range(320))
        + bytes([96 + frame]) * (160 * 120) + bytes([160 - frame]) * (160 * 120)
        for frame in range(8)
    ))
    quiet = ["ffmpeg", "-nostdin", "-hide_banner", "-loglevel", "verbose", "-xerror"]
    bitstream = receipt.root / "nvenc.h264"
    decoded = receipt.root / "nvdec.framemd5"
    if receipt.command("nvenc", [
        *quiet, "-f", "rawvideo", "-pixel_format", "yuv420p", "-video_size", "320x240",
        "-framerate", "8", "-i", raw, "-frames:v", "8", "-c:v", "h264_nvenc", "-gpu", "0",
        "-bf", "0", "-f", "h264", bitstream
    ]) or receipt.command("nvdec", [
        *quiet, "-c:v", "h264_cuvid", "-gpu", "0", "-i", bitstream, "-frames:v", "8",
        "-pix_fmt", "nv12", "-f", "framemd5", decoded
    ]):
        raise ValueError("forced NVENC/NVDEC fixture failed")
    frames = [line for line in decoded.read_text().splitlines() if line and not line.startswith("#")]
    if len(frames) != 8 or any(int(row.split(",")[4]) != 320 * 240 * 3 // 2 for row in frames):
        raise ValueError("unexpected NVDEC frame count/format")
    receipt.write("media-status", (
        "PROPRIETARY_CAPS_AND_FIXTURE_OBSERVED\n" if caps_status == 0
        else "PROPRIETARY_FIXTURE_OBSERVED_CAPS_INCOMPLETE\n"
    ))


def reset_observe(receipt):
    preflight(receipt, "nouveau")
    if (PCI / HDA / "driver").is_symlink():
        raise ValueError("separate headless reset profile requires unbound HDA sibling")
    receipt.trace("before")
    receipt.command("reset-pre-gpu", ["lspci", "-nnvv", "-s", BDF])
    receipt.command("reset-pre-hda", ["lspci", "-nnvv", "-s", HDA])
    receipt.snapshot("reset_method", PCI / BDF / "reset_method")
    receipt.rpc("reset-pre")
    receipt.marker("reset_begin")
    receipt.write("reset-operator", confirm(
        "Run the prequalified headless retirement externally. Type its command receipt ID within 30 seconds."
    ) + "\n")
    receipt.marker("reset_end")
    receipt.rpc("reset-post")
    receipt.command("reset-post-gpu", ["lspci", "-nnvv", "-s", BDF])
    receipt.command("reset-post-hda", ["lspci", "-nnvv", "-s", HDA])


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("--out", type=Path, required=True)
    group = parser.add_subparsers(dest="profile", required=True)
    d = group.add_parser("display")
    d.add_argument("--fixture", type=Path, required=True)
    d.add_argument("--card", required=True)
    d.add_argument("--connector", required=True)
    d.add_argument("--connector-id", type=int, required=True)
    d.add_argument("--crtc", type=int, required=True)
    d.add_argument("--plane", type=int, required=True)
    d.add_argument("--edid-sha256", required=True)
    d.add_argument("--pcm")
    d.add_argument("--crc", action="store_true")
    d.add_argument("--hotplug", action="store_true")
    d.add_argument("--firmware", type=Path, required=True)
    m = group.add_parser("media-nouveau")
    m.add_argument("--render", required=True)
    m.add_argument("--firmware", type=Path, required=True)
    prop = group.add_parser("media-proprietary")
    prop.add_argument("--caps", type=Path, required=True)
    r = group.add_parser("observe-reset")
    r.add_argument("--firmware", type=Path, required=True)
    args = parser.parse_args()
    receipt = Receipt(args)
    rc = 1
    try:
        if args.profile == "display":
            display(receipt)
        elif args.profile == "observe-reset":
            reset_observe(receipt)
        else:
            media(receipt, args.profile == "media-proprietary")
        receipt.write("status", "COLLECTED_REQUIRES_VERIFICATION\n")
        rc = 0
    except (OSError, ValueError, subprocess.SubprocessError) as error:
        receipt.write("status", f"INCOMPLETE {error}\n")
    finally:
        if receipt.trace_started:
            try:
                receipt.trace("after")
            except OSError as error:
                receipt.write("trace.unobserved", str(error) + "\n")
                rc = 1
        receipt.command("dmesg", ["dmesg", "--color=never"])
        receipt.manifest()
    return rc


if __name__ == "__main__":
    sys.exit(main())
