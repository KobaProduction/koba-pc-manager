# Third-party notices

Packaging collects dependency names, versions, SPDX expressions and available
license files from the locked Cargo graph for the target platform. Find the
resulting `third-party-notices.txt` beside `LICENSE` on Windows, or in the
Koba PC Manager documentation directory on Linux.

The Manager uses egui, eframe and Glow. Linux packages use the system libraries
declared in their dependency metadata. Cargo.lock records precise crate versions.
