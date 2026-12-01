"""The install/update image never carries the 38 MB NVIDIA GSP pack (Limine loads it into RAM
on every ISO entry, and older installs have 32 MiB system slots). Its NVIDIA entry reads the
pack from the EFI system partition instead (/EFI/SEXOS/NVGSP.PAK, put there by Spindle
`firmware nvidia`), so installed systems get the NVIDIA driver over the air."""
import importlib.util
import tempfile
import unittest
from pathlib import Path

ROOT=Path(__file__).resolve().parents[2]
spec=importlib.util.spec_from_file_location('make_boot_image',ROOT/'scripts'/'make_boot_image.py')
mod=importlib.util.module_from_spec(spec);spec.loader.exec_module(mod)


class InstalledConfig(unittest.TestCase):
    def setUp(self):
        self.iso=(ROOT/'limine.cfg').read_text()
        self.cfg=mod.installed_cfg(self.iso,True)

    def test_nvidia_entry_reads_the_pack_from_the_esp(self):
        self.assertIn(mod.NVIDIA_ENTRY+'\n',self.iso)
        self.assertIn(mod.NV_ISO_PACK,self.iso)
        self.assertIn(mod.NVIDIA_ENTRY+'\n',self.cfg)
        self.assertIn('MODULE_PATH='+mod.NV_ESP_PACK,self.cfg)
        self.assertNotIn(mod.NV_ISO_PACK,self.cfg)
        self.assertIn('boot:///servers/sexgpu-nv',self.cfg)
        # It stays after the main entry, so an update never makes it the default.
        titles=[l for l in self.cfg.splitlines() if l.startswith(':')]
        self.assertEqual(titles[0],':SexOS')
        self.assertEqual(titles[-1],mod.NVIDIA_ENTRY)
        # The ESP keeps short (8.3) names only; the kernel finds the module by this suffix.
        pdx=(ROOT/'crates/sex-pdx/src/nvidia_gpu.rs').read_text()
        self.assertIn('FIRMWARE_MODULE: &str = "NVGSP.PAK"',pdx)
        self.assertTrue(mod.NV_ESP_PACK.endswith('/NVGSP.PAK'))

    def test_other_entries_kept_whole(self):
        iso_entries=[l for l in self.iso.splitlines() if l.startswith(':')]
        self.assertEqual(iso_entries,[l for l in self.cfg.splitlines() if l.startswith(':')])
        self.assertNotIn('boot:///boot.img',self.cfg)
        self.assertIn('boot:///firmware/wifi.pack',self.cfg)
        self.assertNotIn('boot:///firmware/wifi.pack',mod.installed_cfg(self.iso,False))

    def test_image_never_copies_the_pack(self):
        src=(ROOT/'scripts'/'make_boot_image.py').read_text()
        self.assertNotIn('NVGSP.PAK)',src)
        self.assertNotIn('nvidia-gsp',src)

    def test_installed_image_omits_legacy_quil(self):
        self.assertIn('MODULE_PATH=boot:///servers/quil',self.iso)
        self.assertNotIn('MODULE_PATH=boot:///servers/quil',self.cfg)
        with tempfile.TemporaryDirectory() as tmp:
            root=Path(tmp)
            for module in ('apps/hello','servers/silk-shell','servers/quil','programs/quil'):
                path=root/module
                path.parent.mkdir(exist_ok=True)
                path.touch()
            self.assertEqual(set(mod.installed_modules(root)),
                             {root/'apps/hello',root/'servers/silk-shell'})


if __name__=='__main__':unittest.main()
