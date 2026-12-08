#!/bin/bash
# Builds the signed "Harper Fork" app with its update files.
# `./release-fork.sh publish` also uploads them as a GitHub release, where installed copies look
# for updates. Bump "version" in src-tauri/tauri.fork.conf.json first: only a higher one installs.
set -euo pipefail
cd "$(dirname "$0")"

REPO=hlatki01/harper
# The same certificate must sign every release, or macOS asks for Accessibility again.
: "${APPLE_SIGNING_IDENTITY:?set it to the signing certificate (security find-identity -v -p codesigning)}"
conf() { node -p "require('./src-tauri/tauri.fork.conf.json').$1"; }
version=$(conf version)
tag="fork-v$version"
bundle="src-tauri/target/release/bundle/macos/Harper Fork.app"

HARPER_DESKTOP_BUNDLE_ID=$(conf identifier) \
HARPER_DESKTOP_LATEST_VERSION_URL="https://github.com/$REPO/releases/latest/download/latestversion" \
TAURI_SIGNING_PRIVATE_KEY="$HOME/.tauri/harper-fork.key" TAURI_SIGNING_PRIVATE_KEY_PASSWORD="" \
	pnpm tauri build --config src-tauri/tauri.fork.conf.json \
	--config '{"bundle":{"createUpdaterArtifacts":true}}' --bundles app

codesign --verify --strict "$bundle"
release=$(mktemp -d)
# GitHub turns spaces in file names into dots, so the upload gets a name without them.
cp "$bundle.tar.gz" "$release/Harper-Fork.app.tar.gz"
echo "$version" >"$release/latestversion"
VERSION=$version SIGNATURE=$(cat "$bundle.tar.gz.sig") \
URL="https://github.com/$REPO/releases/download/$tag/Harper-Fork.app.tar.gz" node -e '
	const { VERSION, SIGNATURE, URL } = process.env;
	console.log(JSON.stringify({
		version: VERSION,
		pub_date: new Date().toISOString(),
		// shortcut: Apple Silicon only, add "darwin-x86_64" when an Intel Mac needs it.
		platforms: { "darwin-aarch64": { signature: SIGNATURE, url: URL } },
	}));' >"$release/latest.json"

if [ "${1:-}" != publish ]; then
	echo "Built $version: $bundle (update files in $release, not published)"
	exit 0
fi

GH_TOKEN=$(gh auth token --user "${REPO%/*}") gh release create "$tag" "$release"/* \
	--repo "$REPO" --target "$(git rev-parse HEAD)" --title "Harper Fork $version" \
	--notes 'Apple Silicon Macs only. First install: unpack `Harper-Fork.app.tar.gz`, move "Harper Fork" to Applications and open it with right-click > Open (macOS warns because the app is not notarized). After that it updates itself from these releases. The LLM features need [Ollama](https://ollama.com) running locally.'
