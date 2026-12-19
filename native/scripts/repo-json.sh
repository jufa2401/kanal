#!/usr/bin/env bash
# Writes the Homebrew Channel repository JSON (webosbrew's format) for one TV release to stdout.
#   scripts/repo-json.sh dist/dk.kanal.tv_<version>_arm-dist.ipk tv-v<version>
# The release workflow attaches it to the release as repo.json; the Homebrew Channel repository URL is
# https://github.com/jufa2401/kanal/releases/latest/download/repo.json
set -euo pipefail
ipk=${1:?usage: repo-json.sh <ipk> <tag>}
tag=${2:?usage: repo-json.sh <ipk> <tag>}
repo=${GITHUB_REPOSITORY:-jufa2401/kanal}
name=$(basename "$ipk")
version=${tag#tv-v}
sha=$(sha256sum "$ipk" 2>/dev/null || shasum -a 256 "$ipk")
sha=${sha%% *}
size=$(wc -c <"$ipk" | tr -d ' ')
jq -n --arg id dk.kanal.tv --arg version "$version" --arg sha "$sha" --argjson size "$size" \
  --arg ipkUrl "https://github.com/$repo/releases/download/$tag/$name" \
  --arg iconUri "https://raw.githubusercontent.com/$repo/$tag/native/icons/icon-130.png" \
  --arg sourceUrl "https://github.com/$repo" '
  {
    packages: [{
      id: $id,
      title: "Kanal",
      iconUri: $iconUri,
      shortDescription: "Unofficial DR player: live channels and programmes",
      manifest: {
        id: $id,
        version: $version,
        type: "native",
        title: "Kanal",
        appDescription: "Unofficial DR player: live channels and programmes. Based on Bolli DR by aktiwers.",
        iconUri: $iconUri,
        sourceUrl: $sourceUrl,
        rootRequired: true,
        ipkUrl: $ipkUrl,
        ipkHash: { sha256: $sha },
        ipkSize: $size
      }
    }]
  }'
