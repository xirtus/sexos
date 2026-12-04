/*
 * SPDX-License-Identifier: GPL-2.0-or-later OR MIT
 * Fixture for crates/sex-laptop/tests/asus_aml.rs: a pretend ASUS TUF A14 (FA401) WMI
 * device written from the documented protocol: WMNB(instance, method, args) with DSTS/DEVS
 * device ids, and hotkeys through Notify(ATKD, 0xFF) + _WED. Not copied from any firmware.
 * Rebuild the .aml after editing: iasl -p asus_ssdt asus_ssdt.asl
 */
DefinitionBlock ("", "SSDT", 2, "SEXOS", "ASUSWMI", 1)
{
    Scope (\_SB)
    {
        Device (ATKD)
        {
            Name (_HID, "PNP0C14")
            Name (_UID, "ATK")
            Method (_STA, 0, NotSerialized) { Return (0x0F) }
            Name (_WDG, Buffer (40)
            {
                0xD0, 0x5E, 0x84, 0x97, 0x6D, 0x4E, 0xDE, 0x11, 0x8A, 0x39, 0x08, 0x00, 0x20, 0x0C, 0x9A, 0x66,
                0x4E, 0x42, 0x01, 0x02,
                0x35, 0xBB, 0x3C, 0x0B, 0xC2, 0xE3, 0xED, 0x45, 0x91, 0xC2, 0x4C, 0x5A, 0x6D, 0x19, 0x5D, 0x1C,
                0xFF, 0x00, 0x01, 0x08
            })
            Name (THRM, Zero)       // thermal policy, 0 balanced
            Name (RSOC, 0x64)       // charge stop percent
            Name (KBDL, 0x8000)     // keyboard light, never set
            Name (INIT, Zero)
            Name (KEYC, 0xFF)       // last hotkey code
            Method (WMNB, 3, Serialized)
            {
                CreateDWordField (Arg2, Zero, IIA0)
                CreateDWordField (Arg2, 0x04, IIA1)
                Local0 = Arg1
                If (Local0 == 0x54494E49) { INIT = One
                    Return (One) }                               // INIT
                If (Local0 == 0x43455053) { Return (0x00080000) } // SPEC
                If (Local0 == 0x53545344)                         // DSTS
                {
                    If (IIA0 == 0x00120075) { Return (0x00010000 | THRM) }
                    If (IIA0 == 0x00120057) { Return (0x00010000 | RSOC) }
                    If (IIA0 == 0x00050021) { Return (0x00010000 | KBDL) }
                    If (IIA0 == 0x00110013) { Return (0x0001001F) } // 3100 rpm
                    If (IIA0 == 0x00110014) { Return (0x0001001C) } // 2800 rpm
                    Return (Zero)
                }
                If (Local0 == 0x53564544)                         // DEVS
                {
                    If (IIA0 == 0x00120075)
                    {
                        If (IIA1 > 0x02) { Return (Zero) }
                        THRM = IIA1
                        Return (One)
                    }
                    If (IIA0 == 0x00120057) { RSOC = IIA1
                        Return (One) }
                    If (IIA0 == 0x00050021)
                    {
                        If ((IIA1 & 0x80) == Zero) { Return (Zero) }
                        KBDL = (IIA1 & 0x7F)
                        // The firmware reports the change like the Fn key would.
                        KEYC = 0xC4
                        Notify (ATKD, 0xFF)
                        Return (One)
                    }
                    Return (Zero)
                }
                Return (0xFFFFFFFE)
            }
            Method (_WED, 1, NotSerialized)
            {
                If (Arg0 == 0xFF)
                {
                    Local0 = KEYC
                    KEYC = 0xFF
                    Return (Local0)
                }
                Return (Zero)
            }
        }
    }
}
