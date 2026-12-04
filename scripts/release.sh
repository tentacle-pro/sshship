#!/usr/bin/env bash
set -euo pipefail

if [[ $# -ne 1 ]]; then
  echo "Usage: $0 <version>   (e.g. $0 0.1.6 or $0 v0.1.6)" >&2
  exit 1
fi

RAW_VER="$1"
VERSION="${RAW_VER#v}"
if [[ ! "$VERSION" =~ ^[0-9]+\.[0-9]+\.[0-9]+([-.][0-9A-Za-z.]+)?$ ]]; then
  echo "Error: invalid version '$RAW_VER' (expected semver like 0.1.6)" >&2
  exit 1
fi
TAG="v${VERSION}"

ROOT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
cd "$ROOT_DIR"

if [[ -n "$(git status --porcelain)" ]]; then
  echo "Error: working tree is not clean. Commit or stash your changes first." >&2
  exit 1
fi

if git rev-parse -q --verify "refs/tags/${TAG}" >/dev/null; then
  echo "Error: tag ${TAG} already exists." >&2
  exit 1
fi

if ! command -v gh >/dev/null 2>&1; then
  echo "Error: GitHub CLI (gh) is required." >&2
  exit 1
fi

echo "==> [1/6] Bumping Cargo.toml to ${VERSION}..."
python3 - "$VERSION" <<'PY'
import pathlib, re, sys

ver = sys.argv[1]
p = pathlib.Path("Cargo.toml")
text = p.read_text()
updated, count = re.subn(
    r'(\[workspace\.package\]\s+version\s*=\s*")([^"]+)(")',
    rf'\g<1>{ver}\g<3>',
    text,
    count=1,
)
if count != 1:
    raise SystemExit("Failed to update [workspace.package] version in Cargo.toml")
p.write_text(updated)
PY

echo "==> [2/6] Running workspace tests..."
cargo test --workspace

echo "==> [3/6] Building release binary (local multi-core ThinLTO)..."
cargo build --release -p sshship

TARBALL="/tmp/sshship-${TAG}-aarch64-apple-darwin.tar.gz"
echo "==> [4/6] Packaging ${TARBALL}..."
tar -C target/release -czf "$TARBALL" sshship
SHA256="$(shasum -a 256 "$TARBALL" | awk '{print $1}')"
echo "    SHA256: ${SHA256}"

echo "==> [5/6] Updating Formula/sshship.rb..."
python3 - "$VERSION" "$TAG" "$SHA256" <<'PY'
import pathlib, re, sys

ver, tag, sha = sys.argv[1], sys.argv[2], sys.argv[3]
p = pathlib.Path("Formula/sshship.rb")
text = p.read_text()
text, c1 = re.subn(r'(^\s*version\s+")[^"]+(")', rf'\g<1>{ver}\g<2>', text, count=1, flags=re.M)
text, c2 = re.subn(
    r'(^\s*url\s+")https://github\.com/tentacle-pro/sshship/releases/download/[^"]+(")',
    rf'\g<1>https://github.com/tentacle-pro/sshship/releases/download/{tag}/sshship-{tag}-aarch64-apple-darwin.tar.gz\g<2>',
    text,
    count=1,
    flags=re.M,
)
text, c3 = re.subn(r'(^\s*sha256\s+")[^"]+(")', rf'\g<1>{sha}\g<2>', text, count=1, flags=re.M)
if c1 != 1 or c2 != 1 or c3 != 1:
    raise SystemExit(f"Failed to update Formula/sshship.rb ({c1}, {c2}, {c3})")
p.write_text(text)
PY

echo "==> [6/6] Committing, tagging ${TAG}, pushing, and creating GitHub Release..."
git add Cargo.toml Cargo.lock Formula/sshship.rb
git commit -m "chore(release): ${TAG}"
git tag -a "$TAG" -m "Release ${TAG}"
git push origin main "$TAG"
gh release create "$TAG" "$TARBALL" --title "$TAG" --generate-notes

echo ""
echo "✓ Released ${TAG}!"
echo "  Run: brew update && brew upgrade sshship"
