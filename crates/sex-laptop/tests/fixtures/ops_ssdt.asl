/*
 * Operators real firmware leans on in its helpers, each as a method that returns Zero when
 * the interpreter got it right and the number of the failed check otherwise.
 * See crates/sex-laptop/tests/aml_ops.rs.
 */
DefinitionBlock ("", "SSDT", 2, "SEXOS", "AMLOPS", 0x00000001)
{
    Scope (\_SB)
    {
        Mutex (MUTX, 0x00)
        Event (EVNT)
        Name (STR0, "Hello, firmware")
        Name (BUF0, Buffer (0x06) { 0x10, 0x20, 0x30, 0x40, 0x50, 0x60 })
        OperationRegion (RAM1, SystemMemory, 0x00400000, 0x40)
        Field (RAM1, ByteAcc, NoLock, Preserve)
        {
            WIDE,   128,
            BYT0,   8,
            FLAG,   1
        }

        Method (TNOT, 0, NotSerialized)
        {
            Local0 = Zero
            Local1 = 0x05
            If (!Local0) {} Else { Return (One) }
            If (!Local1) { Return (0x02) }
            If ((!Local0 || (Local1 == 0x09))) {} Else { Return (0x03) }
            If ((!Local1 && (Local1 == 0x05))) { Return (0x04) }
            FLAG = Zero
            If (!FLAG) {} Else { Return (0x05) }
            Local2 = !Local1
            If ((Local2 != Zero)) { Return (0x06) }
            While (!Local0) { Local0 = One }
            If ((Local0 != One)) { Return (0x07) }
            Return (Zero)
        }

        Method (TMID, 0, NotSerialized)
        {
            Local0 = STR0
            Mid (Local0, Zero, 0x05, Local1)
            If ((Local1 != "Hello")) { Return (One) }
            Mid (Local0, 0x07, 0x64, Local1)
            If ((Local1 != "firmware")) { Return (0x02) }
            Mid (Local0, 0x40, 0x04, Local1)
            If ((SizeOf (Local1) != Zero)) { Return (0x03) }
            Local2 = BUF0
            Mid (Local2, 0x02, 0x02, Local3)
            If ((SizeOf (Local3) != 0x02)) { Return (0x04) }
            If ((DerefOf (Local3 [One]) != 0x40)) { Return (0x05) }
            Mid (STR0, 0x07, 0x04, WIDE)
            Local4 = WIDE
            If ((DerefOf (Local4 [Zero]) != 0x66)) { Return (0x06) }
            If ((DerefOf (Local4 [0x04]) != Zero)) { Return (0x07) }
            Return (Zero)
        }

        Method (TSTR, 0, NotSerialized)
        {
            Local0 = 0x1A2B
            ToHexString (Local0, Local1)
            If ((ObjectType (Local1) != 0x02)) { Return (One) }
            If ((SizeOf (Local1) == Zero)) { Return (0x02) }
            ToDecimalString (0x7B, Local2)
            If ((Local2 != "123")) { Return (0x03) }
            Local3 = Concatenate ("Local0 =", Local0)
            If ((ObjectType (Local3) != 0x02)) { Return (0x04) }
            If ((SizeOf (Local3) <= 0x08)) { Return (0x05) }
            Local4 = Concatenate ("ab", "cd")
            If ((Local4 != "abcd")) { Return (0x06) }
            Local5 = ToBuffer (STR0)
            If ((SizeOf (Local5) != 0x10)) { Return (0x07) }
            ToString (BUF0, 0x03, Local6)
            If ((SizeOf (Local6) != 0x03)) { Return (0x08) }
            If ((SizeOf (STR0) != 0x0F)) { Return (0x09) }
            If ((DerefOf (STR0 [One]) != 0x65)) { Return (0x0A) }
            Local7 = ToInteger ("0x40")
            If ((Local7 != 0x40)) { Return (0x0B) }
            Debug = Local3
            Debug = Concatenate ("Value: ", ToHexString (Local0))
            Return (Zero)
        }

        Method (TSYN, 0, Serialized)
        {
            Local0 = Acquire (MUTX, 0x03E8)
            If ((Local0 != Zero)) { Return (One) }
            Release (MUTX)
            If (Acquire (MUTX, 0xFFFF)) { Return (0x02) }
            Release (MUTX)
            Signal (EVNT)
            Local1 = Wait (EVNT, 0x0A)
            If ((Local1 != Zero)) { Return (0x03) }
            Local2 = Wait (EVNT, One)
            If ((Local2 == Zero)) { Return (0x04) }
            Reset (EVNT)
            Return (Zero)
        }

        Method (NORT, 1, NotSerialized)
        {
            If ((Arg0 == One)) { BYT0 = 0x5A }
        }

        Method (TFLD, 0, NotSerialized)
        {
            NORT (One)
            If ((BYT0 != 0x5A)) { Return (One) }
            WIDE = 0x1122334455667788
            Local0 = WIDE
            If ((ObjectType (Local0) != 0x03)) { Return (0x02) }
            If ((DerefOf (Local0 [Zero]) != 0x88)) { Return (0x03) }
            If ((DerefOf (Local0 [0x08]) != Zero)) { Return (0x04) }
            WIDE = "xyz"
            Local1 = WIDE
            If ((DerefOf (Local1 [0x02]) != 0x7A)) { Return (0x05) }
            If ((DerefOf (Local1 [0x03]) != Zero)) { Return (0x06) }
            Local2 = Zero
            Local2 = ~Local2
            Local2 &= One
            If ((Local2 != One)) { Return (0x07) }
            If (CondRefOf (\_SB.NORT)) {} Else { Return (0x08) }
            If (CondRefOf (\_SB.NOPE)) { Return (0x09) }
            Return (Zero)
        }
    }
}
