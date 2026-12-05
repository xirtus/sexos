/*
 * The x17 R1 dGPU power-on pattern (\_SB.PC00.PGON, PEG1._PS0) cut down to what the AML
 * interpreter has to get right: a Serialized method that calls helpers, one helper that
 * ends without Return as a statement, one that fails deep inside a nested call, and a
 * trivial _PS0 run after that failure. See crates/sex-laptop/tests/dgpu_aml.rs.
 */
DefinitionBlock ("", "SSDT", 2, "SEXOS", "DGPUTEST", 0x00000001)
{
    Scope (\_SB)
    {
        Name (PION, Zero)
        Name (HPEX, One)
        Name (HPSX, Zero)
        Name (STEP, Zero)

        // Ends without Return when Arg0 == 1, like the x17's PGSC.
        Method (PGSC, 2, Serialized)
        {
            If ((Arg0 == One))
            {
                STEP = Arg1
            }
            Else
            {
                Return (Zero)
            }
        }

        Method (CCHK, 2, NotSerialized)
        {
            If ((Arg0 == 0x05))
            {
                Return (Zero)
            }
            Return (One)
        }

        Method (PGON, 1, Serialized)
        {
            PION = Arg0
            PGSC (Arg0, 0x07)
            If ((CCHK (PION, One) == Zero))
            {
                Return (Zero)
            }
            STEP = (STEP + 0x10)
            Return (0x0A)
        }

        // Fails deep inside a nested call: LEqual on a package.
        Method (BAD2, 0, NotSerialized)
        {
            Local0 = Package (0x01) { One }
            If ((Local0 == One))
            {
                Return (One)
            }
            Return (Zero)
        }

        Method (BAD1, 1, Serialized)
        {
            Name (TEMP, Zero)
            TEMP = Arg0
            If ((BAD2 () == Zero))
            {
                Return (0x02)
            }
            Return (0x03)
        }

        Method (POFF, 0, Serialized)
        {
            Return (BAD1 (One))
        }

        Method (_PS0, 0, Serialized)
        {
            If ((HPEX == One))
            {
                HPEX = Zero
                HPSX = One
            }
        }

        // The x17's \MDBG debug-print helper: Local0 = Acquire (...), then If (Local0 == Zero).
        Mutex (MMUT, 0x00)
        Name (PRNT, Zero)
        Method (MDBG, 1, Serialized)
        {
            Local0 = Acquire (MMUT, 0x03E8)
            If ((Local0 == Zero))
            {
                PRNT = Arg0
                Release (MMUT)
            }
            Return (Local0)
        }

        Method (PGOF, 0, Serialized)
        {
            MDBG (0x55)
            Return (0x0B)
        }

        // A Name declared in a method that returns from inside a nested call, twice.
        Method (LOCL, 1, Serialized)
        {
            Name (SEEN, Zero)
            SEEN = Arg0
            Return (SEEN)
        }

        Method (TWCE, 0, NotSerialized)
        {
            Local0 = LOCL (0x03)
            Local1 = LOCL (0x04)
            Return ((Local0 + Local1))
        }
    }
}
