DefinitionBlock ("", "SSDT", 2, "SEXOS", "BADTERM", 1)
{
    Name (PKG0, Package (2) { One })
    Method (FAIL, 0) {
        Return (LEqual (DerefOf (Index (PKG0, One)), Zero))
    }
    Method (OUTR, 0) {
        Local0 = FAIL ()
        Return (0x33)
    }
    Method (GOOD, 0) { Return (0x77) }
}
