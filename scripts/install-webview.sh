#!/bin/sh
# Install into the standard per-user location. Quit the app first.
set -eu
fail() { printf '%s\n' "$*" >&2; exit 1; }
feed=${HERDR_RELEASES_URL:-https://awesomebytes.github.io/herdr-app}
bin="$HOME/.local/bin"
config=${HERDR_APP_HOME:-${XDG_CONFIG_HOME:-$HOME/.config}/herdr-app}
case "$(uname -s)" in
  Linux) os=linux; base=${XDG_DATA_HOME:-$HOME/.local/share}; name=herdr-app ;;
  Darwin) os=macos; base=$HOME/Applications; name=Herdr.app ;;
  *) fail 'Use Linux or Apple Silicon macOS. Windows has a PowerShell installer.' ;;
esac
case "$(uname -m)" in
  x86_64|amd64) arch=x86_64 ;;
  aarch64|arm64) arch=aarch64 ;;
  *) fail "Unsupported processor" ;;
esac
if [ "$os" = macos ] && [ "$(sysctl -n hw.optional.arm64 2>/dev/null || true)" = 1 ]; then
  arch=aarch64
fi
target="$os-$arch"
app="$base/$name"
[ ! -L "$app" ] || fail "Refusing to replace a symbolic link at $app"
mkdir -p "$base" "$bin" "$config/mods"
stage=$(mktemp -d "$base/.herdr-install.XXXXXXXX")
printf 'Installation and backup directory is %s\n' "$stage"
fetch() {
  curl -fsSL --retry 3 --max-time 600 "$1" -o "$2"
}
archive() {
  entry=$(tr -d '\n\r ' <"$1" | sed -n "s/.*\"$target\":{\([^}]*\)}.*/\1/p")
  url=$(printf '%s' "$entry" | sed -n 's/.*"url":"\([^"]*\)".*/\1/p')
  want=$(printf '%s' "$entry" | sed -n 's/.*"sha256":"\([^"]*\)".*/\1/p')
  [ -n "$url" ] && [ "${#want}" = 64 ] || fail "No release for $target"
  fetch "$url" "$stage/archive"
  if command -v sha256sum >/dev/null; then
    sum=$(sha256sum "$stage/archive")
  else
    sum=$(shasum -a 256 "$stage/archive")
  fi
  [ "${sum%% *}" = "$want" ] || fail 'SHA-256 mismatch. Installation stopped.'
  tar -xzf "$stage/archive" -C "$stage"
  unlink "$stage/archive"
}
fetch "$feed/app/latest.json" "$stage/app.json"
archive "$stage/app.json"
if [ "$os" = linux ]; then
  exe=herdr-app
  resources=$stage/$name
else
  exe=Contents/MacOS/Herdr
  resources=$stage/$name/Contents/Resources
  signature=$(/usr/bin/codesign -dvv "$stage/$name" 2>&1) || fail 'Missing release signature'
  /usr/bin/codesign --verify --deep --strict "$stage/$name"
  if printf '%s\n' "$signature" | grep -qx 'Signature=adhoc'; then
    /usr/libexec/PlistBuddy -c "Add :LSEnvironment:PATH string $bin:/opt/homebrew/bin:/usr/local/bin:/usr/bin:/bin" "$stage/$name/Contents/Info.plist"
    /usr/bin/codesign --force --sign - "$stage/$name"
    echo 'This build is ad hoc signed. If blocked, review Open Anyway in Privacy & Security.'
  elif ! printf '%s\n' "$signature" | grep -q '^Authority=Developer ID Application:'; then
    fail 'Unexpected signing identity'
  fi
fi
[ -x "$stage/$name/$exe" ] && [ -x "$(dirname "$stage/$name/$exe")/herdr-webview" ] || fail 'Incomplete app'
for file in mod.json main.js link.js; do
  [ -s "$resources/browser/$file" ] || fail 'Incomplete browser mod'
done
if [ ! -e "$bin/herdr-core" ] && ! command -v herdr-core >/dev/null; then
  upstream=https://releases.herdr.dev
  if [ "$os" = linux ]; then
    fetch "$upstream/core/latest.json" "$stage/core.json"
    archive "$stage/core.json"
    "$stage/herdr-core" --version
    install -m 755 "$stage/herdr-core" "$bin/herdr-core"
    unlink "$stage/herdr-core"
    if [ ! -e "$bin/hc" ] && ! command -v hc >/dev/null; then ln -s herdr-core "$bin/hc"; fi
  else
    fetch "$upstream/core/install.sh" "$stage/core.sh"
    HERDR_RELEASES_URL=$upstream HC_INSTALL_DIR="$bin" sh "$stage/core.sh"
  fi
fi
# Move aside any staged stock release too. A stable version wins over
# a prerelease with the same numeric version on the next app launch.
for suffix in .new .new.json .new.noindex .new.json.noindex; do
  if [ -e "$app$suffix" ]; then mv "$app$suffix" "$stage/previous$suffix"; fi
done
if [ -e "$app" ]; then mv "$app" "$stage/previous"; fi
if ! mv "$stage/$name" "$app"; then
  if [ -e "$stage/previous" ]; then mv "$stage/previous" "$app"; fi
  fail 'Could not install the application'
fi
ln -sfn "$app/$exe" "$bin/herdr-app"
if [ "$os" = linux ]; then
  mkdir -p "$base/applications" "$base/icons/hicolor/scalable/apps"
  cp "$app/herdr-app.svg" "$base/icons/hicolor/scalable/apps/herdr-app.svg"
  cat >"$base/applications/herdr-app.desktop" <<DESKTOP
[Desktop Entry]
Type=Application
Name=Herdr (web view)
Exec="$bin/herdr-app"
Icon=herdr-app
Terminal=false
Categories=Development;
StartupWMClass=herdr-app
DESKTOP
else
  /System/Library/Frameworks/CoreServices.framework/Frameworks/LaunchServices.framework/Support/lsregister -f "$app" || true
fi
mod=$config/mods/browser
if [ -e "$mod" ] || [ -L "$mod" ]; then
  echo "Kept existing mod at $mod. The bundled version is in the installed app."
else
  cp -R "$app${resources#"$stage/$name"}/browser" "$mod"
fi
echo 'Open Herdr and choose Open browser to the right from the command palette.'
echo 'To return to stock, quit Herdr, move mods/browser out of the mods folder and run'
echo 'curl -fsSL https://releases.herdr.dev/app/install.sh | sh'
