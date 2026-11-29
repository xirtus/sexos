"""The install image (loaded into RAM on every ISO entry) never carries the 38 MB NVIDIA
GSP pack and has no NVIDIA entry; the update image (--with-nvidia, what OTA writes into a
system slot) carries both, so installed systems get the NVIDIA driver over the air."""
import importlib.util
import unittest
from pathlib import Path

ROOT=Path(__file__).resolve().parents[2]
spec=importlib.util.spec_from_file_location('make_boot_image',ROOT/'scripts'/'make_boot_image.py')
mod=importlib.util.module_from_spec(spec);spec.loader.exec_module(mod)


class InstalledConfig(unittest.TestCase):
    def setUp(self):
        self.iso=(ROOT/'limine.cfg').read_text()
        self.cfg=mod.installed_cfg(self.iso,True)

    def test_no_nvidia_entry_or_pack(self):
        self.assertIn(mod.NVIDIA_ENTRY+'\n',self.iso)
        self.assertNotIn('NVIDIA',self.cfg)
        self.assertNotIn('nvidia-gsp.pack',self.cfg)
        self.assertNotIn('sexgpu-nv',self.cfg)

    def test_other_entries_kept_whole(self):
        iso_entries=[l for l in self.iso.splitlines() if l.startswith(':') and l!=mod.NVIDIA_ENTRY]
        self.assertEqual(iso_entries,[l for l in self.cfg.splitlines() if l.startswith(':')])
        self.assertNotIn('boot:///boot.img',self.cfg)
        self.assertIn('boot:///firmware/wifi.pack',self.cfg)
        self.assertNotIn('boot:///firmware/wifi.pack',mod.installed_cfg(self.iso,False))

    def test_update_image_keeps_the_nvidia_entry(self):
        cfg=mod.installed_cfg(self.iso,True,True)
        self.assertIn(mod.NVIDIA_ENTRY+'\n',cfg)
        self.assertIn('boot:///firmware/nvidia-gsp.pack',cfg)
        self.assertIn('boot:///servers/sexgpu-nv',cfg)
        self.assertNotIn('boot:///boot.img',cfg)
        # It stays after the main entry, so an update never makes it the default.
        titles=[l for l in cfg.splitlines() if l.startswith(':')]
        self.assertEqual(titles[0],':SexOS')
        self.assertEqual(titles[-1],mod.NVIDIA_ENTRY)

    def test_pack_only_when_it_holds_files(self):
        import tempfile,struct
        with tempfile.TemporaryDirectory() as d:
            p=Path(d)/'nvidia-gsp.pack'
            self.assertFalse(mod.nvidia_pack_usable(p))
            p.write_bytes(b'SEXNVFW1'+struct.pack('<II',0,0))
            self.assertFalse(mod.nvidia_pack_usable(p))
            p.write_bytes(b'SEXNVFW1'+struct.pack('<II',5,0))
            self.assertTrue(mod.nvidia_pack_usable(p))

    def test_image_copies_the_pack_only_with_nvidia(self):
        src=(ROOT/'scripts'/'make_boot_image.py').read_text()
        self.assertIn("if nvidia:run('mcopy'",src)


if __name__=='__main__':unittest.main()
