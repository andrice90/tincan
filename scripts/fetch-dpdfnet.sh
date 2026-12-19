#!/bin/sh
# macOS and Linux version of fetch-dpdfnet.ps1: downloads the DPDFNet 48 kHz streaming model
# (Apache-2.0, https://huggingface.co/Ceva-IP/DPDFNet) into crates/tincan-audio/models/, where
# tincan-audio's build.rs embeds it. Same pinned revision and sha256 as the PowerShell script.
set -eu
revision=dd6818d00f50c836fed43a6243ebe49116de5964
sha256=7f0575a5cec0ba4ffd8f8bd657e06d007e4ccdd955d76faab922b9d3291dc14b
name=dpdfnet2_48khz_hr.onnx
dir="$(cd "$(dirname "$0")/.." && pwd)/crates/tincan-audio/models"
dest="$dir/$name"
mkdir -p "$dir"
sum() { shasum -a 256 "$1" | cut -d' ' -f1; }
if [ -f "$dest" ] && [ "$(sum "$dest")" = "$sha256" ]; then
    echo "$name is already there"
    exit 0
fi
curl -fsSL -o "$dest.part" "https://huggingface.co/Ceva-IP/DPDFNet/resolve/$revision/onnx/$name?download=true"
got="$(sum "$dest.part")"
if [ "$got" != "$sha256" ]; then
    rm -f "$dest.part"
    echo "sha256 mismatch for $name: $got" >&2
    exit 1
fi
mv -f "$dest.part" "$dest"
echo "saved $dest"
