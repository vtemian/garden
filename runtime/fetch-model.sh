#!/bin/sh
set -eu
revision=90862c4b9d2787eaed51d12237eafdfe7c5f6077
name=Qwen3-1.7B-Q8_0.gguf
curl --retry 2 -fsSL --max-time 600 -o "$name.part" \
    "https://huggingface.co/Qwen/Qwen3-1.7B-GGUF/resolve/$revision/$name?download=true"
echo "061b54daade076b5d3362dac252678d17da8c68f07560be70818cace6590cb1a  $name.part" | sha256sum -c -
chmod 444 "$name.part"
mv "$name.part" "$name"
