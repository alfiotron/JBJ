#!/bin/bash
# Regenerates the Java reference outputs used by src-tauri/tests/golden_resize.rs.
# Needs a JDK and the original MangaResize.java and BlueNoiseMask.java (Legato source site "JBJ")
# copied to .legato/lab/java-ref/JBJ/, plus Harness.java and MaskHarness.java in .legato/lab/java-ref/.
set -euo pipefail
cd "$(dirname "$0")/.."
REF=.legato/lab/java-ref
F=src-tauri/tests/fixtures/resize
javac -d "$REF/classes" "$REF/JBJ/MangaResize.java" "$REF/Harness.java" "$REF/JBJ/BlueNoiseMask.java" "$REF/MaskHarness.java"
grep -v '^#' "$F/cases.txt" | while read -r name in w h algo dither rot aa aam ad lift; do
  [ -z "$name" ] && continue
  java -cp "$REF/classes" Harness "$F/$in.tif" "$F/java_$name.tif" "$w" "$h" "$algo" "$dither" "$rot" "$aa" "$aam" "$ad" "$lift"
  echo "java_$name.tif"
done
grep -v '^#' "$F/mask_cases.txt" | while read -r name in dx dy cov edge area thr; do
  [ -z "$name" ] && continue
  cp "$F/$in.tif" "$F/javamask_$name.tif"
  java -cp "$REF/classes" MaskHarness "$F/javamask_$name.tif" "$dx" "$dy" "$cov" "$edge" "$area" "$thr" > /dev/null
  echo "javamask_$name.tif"
done
