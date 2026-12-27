#!/bin/bash
set -euo pipefail

PROJECT_DIR="$(cd "$(dirname "$0")/.." && pwd)"
APP_NAME="AgentTokenMonitor"
RUST_BIN="agent-token-monitor"
UNIVERSAL=1
OUT_DIR="${PROJECT_DIR}/dist"
VERSION=""
TAG=""

while [ "$#" -gt 0 ]; do
  case "$1" in
    --version)
      VERSION="$2"
      shift 2
      ;;
    --tag)
      TAG="$2"
      shift 2
      ;;
    --out-dir)
      OUT_DIR="$2"
      shift 2
      ;;
    --universal)
      UNIVERSAL=1
      shift
      ;;
    --single-arch)
      UNIVERSAL=0
      shift
      ;;
    *)
      echo "Unknown option: $1" >&2
      exit 1
      ;;
  esac
done

if [ -z "${VERSION}" ]; then
  VERSION="$(awk -F'"' '/^version *=/{print $2; exit}' "${PROJECT_DIR}/Cargo.toml")"
fi
VERSION="${VERSION#v}"
if [ -z "${TAG}" ]; then
  TAG="v${VERSION}"
fi

mkdir -p "${OUT_DIR}"
BUILD_TMP="$(mktemp -d)"
trap 'rm -rf "${BUILD_TMP}"' EXIT

APP_BUNDLE="${BUILD_TMP}/${APP_NAME}.app"
CONTENTS_DIR="${APP_BUNDLE}/Contents"
MACOS_DIR="${CONTENTS_DIR}/MacOS"
RESOURCES_DIR="${CONTENTS_DIR}/Resources"
DMG_STAGE="${BUILD_TMP}/dmg-stage"
CLI_STAGE="${BUILD_TMP}/cli-stage"

ARCH_LABEL="universal"
if [ "${UNIVERSAL}" -eq 0 ]; then
  ARCH_LABEL="$(uname -m)"
fi

echo "==> Packaging ${APP_NAME} ${TAG} (version=${VERSION}, arch=${ARCH_LABEL})"

echo "[1/6] Building Rust release binary..."
if [ "${UNIVERSAL}" -eq 1 ]; then
  (cd "${PROJECT_DIR}" && cargo build --release --locked --target aarch64-apple-darwin --bin "${RUST_BIN}")
  (cd "${PROJECT_DIR}" && cargo build --release --locked --target x86_64-apple-darwin --bin "${RUST_BIN}")
  lipo -create \
    "${PROJECT_DIR}/target/aarch64-apple-darwin/release/${RUST_BIN}" \
    "${PROJECT_DIR}/target/x86_64-apple-darwin/release/${RUST_BIN}" \
    -output "${BUILD_TMP}/${RUST_BIN}"
else
  (cd "${PROJECT_DIR}" && cargo build --release --locked --bin "${RUST_BIN}")
  cp "${PROJECT_DIR}/target/release/${RUST_BIN}" "${BUILD_TMP}/${RUST_BIN}"
fi
chmod +x "${BUILD_TMP}/${RUST_BIN}"

echo "[2/6] Generating dark vector app icon..."
cat > "${BUILD_TMP}/gen_icon.swift" <<'SWIFT'
import Cocoa

let size: CGFloat = 1024
let rep = NSBitmapImageRep(
    bitmapDataPlanes: nil,
    pixelsWide: Int(size),
    pixelsHigh: Int(size),
    bitsPerSample: 8,
    samplesPerPixel: 4,
    hasAlpha: true,
    isPlanar: false,
    colorSpaceName: .deviceRGB,
    bytesPerRow: 0,
    bitsPerPixel: 0
)!

NSGraphicsContext.saveGraphicsState()
NSGraphicsContext.current = NSGraphicsContext(bitmapImageRep: rep)

let rect = NSRect(x: 48, y: 48, width: size - 96, height: size - 96)
let bgPath = NSBezierPath(roundedRect: rect, xRadius: 210, yRadius: 210)
let grad = NSGradient(colors: [
    NSColor(srgbRed: 0.03, green: 0.07, blue: 0.16, alpha: 1),
    NSColor(srgbRed: 0.09, green: 0.14, blue: 0.30, alpha: 1)
])!
grad.draw(in: bgPath, angle: -45)

NSColor(srgbRed: 0.22, green: 0.74, blue: 0.97, alpha: 0.42).setStroke()
bgPath.lineWidth = 12
bgPath.stroke()

let barColors: [NSColor] = [
    NSColor(srgbRed: 0.22, green: 0.74, blue: 0.97, alpha: 0.95),
    NSColor(srgbRed: 0.06, green: 0.73, blue: 0.51, alpha: 0.95),
    NSColor(srgbRed: 0.96, green: 0.62, blue: 0.04, alpha: 0.95),
    NSColor(srgbRed: 0.65, green: 0.55, blue: 0.98, alpha: 0.95),
]
let heights: [CGFloat] = [260, 440, 600, 380]
for i in 0..<4 {
    let bx = 220 + CGFloat(i) * 155
    let by: CGFloat = 220
    let bw: CGFloat = 105
    let bh = heights[i]
    let bp = NSBezierPath(roundedRect: NSRect(x: bx, y: by, width: bw, height: bh), xRadius: 24, yRadius: 24)
    barColors[i].setFill()
    bp.fill()
}

let bolt = NSBezierPath()
bolt.move(to: NSPoint(x: 190, y: 710))
bolt.line(to: NSPoint(x: 370, y: 710))
bolt.line(to: NSPoint(x: 465, y: 830))
bolt.line(to: NSPoint(x: 570, y: 590))
bolt.line(to: NSPoint(x: 665, y: 750))
bolt.line(to: NSPoint(x: 835, y: 750))
bolt.lineWidth = 28
bolt.lineCapStyle = .round
bolt.lineJoinStyle = .round
NSColor(srgbRed: 0.22, green: 0.88, blue: 0.96, alpha: 1.0).setStroke()
bolt.stroke()

NSGraphicsContext.restoreGraphicsState()

if let png = rep.representation(using: .png, properties: [:]) {
    try png.write(to: URL(fileURLWithPath: CommandLine.arguments[1]))
}
SWIFT

swiftc -O "${BUILD_TMP}/gen_icon.swift" -framework Cocoa -o "${BUILD_TMP}/gen_icon"
"${BUILD_TMP}/gen_icon" "${BUILD_TMP}/icon_1024.png"

ICONSET_DIR="${BUILD_TMP}/AppIcon.iconset"
mkdir -p "${ICONSET_DIR}"
for sz in 16 32 128 256 512; do
  sips -z "$sz" "$sz" "${BUILD_TMP}/icon_1024.png" --out "${ICONSET_DIR}/icon_${sz}x${sz}.png" >/dev/null
  double_sz=$((sz * 2))
  sips -z "$double_sz" "$double_sz" "${BUILD_TMP}/icon_1024.png" --out "${ICONSET_DIR}/icon_${sz}x${sz}@2x.png" >/dev/null
done
iconutil -c icns "${ICONSET_DIR}" -o "${BUILD_TMP}/AppIcon.icns"

echo "[3/6] Compiling Swift macOS wrapper..."
SDK_PATH="$(xcrun --show-sdk-path)"
if [ "${UNIVERSAL}" -eq 1 ]; then
  swiftc -O -parse-as-library -sdk "${SDK_PATH}" -target arm64-apple-macosx12.0 \
    "${PROJECT_DIR}/macos/AgentTokenMonitorApp.swift" \
    -framework Cocoa -framework WebKit -framework UniformTypeIdentifiers \
    -o "${BUILD_TMP}/${APP_NAME}-arm64"
  swiftc -O -parse-as-library -sdk "${SDK_PATH}" -target x86_64-apple-macosx12.0 \
    "${PROJECT_DIR}/macos/AgentTokenMonitorApp.swift" \
    -framework Cocoa -framework WebKit -framework UniformTypeIdentifiers \
    -o "${BUILD_TMP}/${APP_NAME}-x86_64"
  lipo -create \
    "${BUILD_TMP}/${APP_NAME}-arm64" \
    "${BUILD_TMP}/${APP_NAME}-x86_64" \
    -output "${BUILD_TMP}/${APP_NAME}"
else
  swiftc -O -parse-as-library \
    "${PROJECT_DIR}/macos/AgentTokenMonitorApp.swift" \
    -framework Cocoa -framework WebKit -framework UniformTypeIdentifiers \
    -o "${BUILD_TMP}/${APP_NAME}"
fi

echo "[4/6] Assembling and ad-hoc signing ${APP_NAME}.app..."
mkdir -p "${MACOS_DIR}" "${RESOURCES_DIR}"
cp "${BUILD_TMP}/${APP_NAME}" "${MACOS_DIR}/${APP_NAME}"
cp "${BUILD_TMP}/${RUST_BIN}" "${RESOURCES_DIR}/${RUST_BIN}"
cp "${BUILD_TMP}/AppIcon.icns" "${RESOURCES_DIR}/AppIcon.icns"
chmod +x "${MACOS_DIR}/${APP_NAME}" "${RESOURCES_DIR}/${RUST_BIN}"

BUNDLE_BUILD="${VERSION%%-*}"
cat > "${CONTENTS_DIR}/Info.plist" <<PLIST
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
  <key>CFBundleDevelopmentRegion</key>
  <string>zh_CN</string>
  <key>CFBundleExecutable</key>
  <string>AgentTokenMonitor</string>
  <key>CFBundleIconFile</key>
  <string>AppIcon</string>
  <key>CFBundleIdentifier</key>
  <string>com.agent.tokenmonitor</string>
  <key>CFBundleInfoDictionaryVersion</key>
  <string>6.0</string>
  <key>CFBundleName</key>
  <string>Agent Token Monitor</string>
  <key>CFBundleDisplayName</key>
  <string>Agent Token Monitor</string>
  <key>CFBundlePackageType</key>
  <string>APPL</string>
  <key>CFBundleShortVersionString</key>
  <string>${VERSION}</string>
  <key>CFBundleVersion</key>
  <string>${BUNDLE_BUILD}</string>
  <key>LSMinimumSystemVersion</key>
  <string>12.0</string>
  <key>LSUIElement</key>
  <false/>
  <key>NSHighResolutionCapable</key>
  <true/>
  <key>NSRequiresAquaSystemAppearance</key>
  <false/>
  <key>NSAppTransportSecurity</key>
  <dict>
    <key>NSAllowsLocalNetworking</key>
    <true/>
  </dict>
</dict>
</plist>
PLIST

codesign --force --deep --sign - "${APP_BUNDLE}"
codesign --verify --deep --strict "${APP_BUNDLE}"

echo "[5/6] Building DMG installer..."
DMG_OUT="${OUT_DIR}/${APP_NAME}-${TAG}-macos-${ARCH_LABEL}.dmg"
rm -rf "${DMG_STAGE}" "${DMG_OUT}"
mkdir -p "${DMG_STAGE}"
cp -R "${APP_BUNDLE}" "${DMG_STAGE}/"
ln -s /Applications "${DMG_STAGE}/Applications"
hdiutil create \
  -volname "Agent Token Monitor" \
  -srcfolder "${DMG_STAGE}" \
  -ov \
  -format UDZO \
  "${DMG_OUT}" >/dev/null

echo "[6/6] Packaging standalone CLI tarball..."
CLI_OUT="${OUT_DIR}/${RUST_BIN}-${TAG}-macos-${ARCH_LABEL}-cli.tar.gz"
rm -rf "${CLI_STAGE}" "${CLI_OUT}"
mkdir -p "${CLI_STAGE}"
cp "${BUILD_TMP}/${RUST_BIN}" "${CLI_STAGE}/${RUST_BIN}"
cp "${PROJECT_DIR}/README.md" "${PROJECT_DIR}/LICENSE" "${CLI_STAGE}/"
tar -C "${CLI_STAGE}" -czf "${CLI_OUT}" "${RUST_BIN}" README.md LICENSE

echo "Done:"
ls -lh "${DMG_OUT}" "${CLI_OUT}"
