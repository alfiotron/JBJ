# JBIG2 fixtures

Embedded JBIG2 streams (PDF organisation: `<name>.page` + optional `<name>.globals`, i.e. the
image stream and its `/JBIG2Globals`) and the images they encode (`*.pbm`, 1 = black).

Source: the test suite of hayro-jbig2 (https://github.com/LaurenzV/hayro, `hayro-jbig2/tests/`,
licensed MIT OR Apache-2.0, © the hayro authors), streams converted from the JBIG2 file
organisation to the embedded one (globals = segments of page 0) by `.legato/lab/jbig2-spike/bench`;
references converted from PNG to PBM. Used only by `tests/jbig2.rs`, never shipped.

`generic.txt` lists the 22 generic-region streams (lossless: decoded and checked pixel by pixel)
with their image; the four streams below are the possibly lossy codings, which JBJ refuses.

| Stream | Coding | Image |
|---|---|---|
| `symbol_global` | arithmetic symbol dictionary in the globals + text region | honeycomb |
| `huffman_text_refine_global_tables` | Huffman tables in the globals, text with refinement | honeycomb |
| `halftone_global` | pattern dictionary in the globals + halftone region | maze |
| `refine_template0` | generic region + refinement, no globals | truchet |
| `generic_template0` | arithmetic generic region, no globals | truchet |
