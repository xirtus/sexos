# SPDX-License-Identifier: GPL-2.0-or-later OR MIT
import unittest
import sf_hdmi_dump as sf


class Decode(unittest.TestCase):
    # SexOS v263 SF0 words from X17_GA104_V263_LG_DESKTOP_GEOMETRY.md.
    V263 = [0x201, 0x0, 0x000D0282, 0x002812E5, 0x00004010, 0, 0]

    def head(self, hdmi_ctrl, status=0):
        w = list(self.V263)
        w[1] = status
        table = {sf.SF_USER(0) + 4 * i: v for i, v in enumerate(w)}
        table[sf.SF_HDMI_CTRL(0)] = hdmi_ctrl
        return sf.decode_head(lambda reg: table.get(reg, 0), 0)

    def test_v263_avi_fields(self):
        avi = self.head(0x01020038)["avi"]["avi"]
        self.assertEqual(avi["octets"], "82 02 0d e5 12 28 00 10 40 00 00 00 00 00 00 00 00")
        self.assertTrue(avi["checksum_ok"])
        self.assertEqual((avi["scan_text"], avi["vic"], avi["rgb_quant_text"]),
                         ("underscan", 16, "default"))
        self.assertEqual((avi["picture_aspect_M"], avi["active_aspect_R"],
                          avi["it_content_ITC"], avi["ycc_quant_YQ"]), (2, 8, 0, 1))

    def test_reset_value_hdmi_ctrl_means_not_on_wire(self):
        head = self.head(0x01020038)      # value logged by v240
        self.assertTrue(head["hdmi_ctrl"]["is_reset_value"])
        self.assertEqual(head["hdmi_ctrl"]["enable"], 0)
        self.assertIn("NOT proven", sf.verdict({"heads": [head]})[0])

    def test_enabled_and_sent_is_on_wire(self):
        head = self.head(0x40060038, status=1)   # non-RM gv100 value for 1080p60
        self.assertEqual(head["hdmi_ctrl"]["max_ac_packet"], 6)
        self.assertIn("being transmitted", sf.verdict({"heads": [head]})[0])

    def test_pack_roundtrip_matches_nouveau_layout(self):
        raw = bytes(range(1, 18))
        header = raw[0] | raw[1] << 8 | raw[2] << 16
        words = [int.from_bytes(raw[3:7], "little"), int.from_bytes(raw[7:10], "little"),
                 int.from_bytes(raw[10:14], "little"), int.from_bytes(raw[14:17], "little")]
        self.assertEqual(sf.unpack_frame(header, words), raw)

    def test_predicted_linux_dmt_avi(self):
        # Source inference only: VIC 0, no aspect, full RGB range (see README).
        body = bytes([0x82, 2, 13, 0, 0x12, 0x08, 0x08, 0x00, 0x40]) + bytes(8)
        body = body[:3] + bytes([-sum(body) & 0xFF]) + body[4:]
        avi = sf.decode_avi(body)
        self.assertTrue(avi["checksum_ok"])
        self.assertEqual((avi["vic"], avi["rgb_quant_text"], avi["picture_aspect_M"]),
                         (0, "full", 0))


if __name__ == "__main__":
    unittest.main()
