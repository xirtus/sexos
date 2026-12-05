/* LLD emits one GNU SHA-1 note. Keep the direct-linked image's note mapped. */
SECTIONS {
  .note.gnu.build-id : {
    HIDDEN(nvk_sexos_build_id_note = .);
    *(.note.gnu.build-id)
  }
}
INSERT BEFORE .text;
ASSERT(SIZEOF(.note.gnu.build-id) >= 36, "NVK needs a GNU build ID of at least 20 bytes")
