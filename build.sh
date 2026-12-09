#!/bin/bash
set -euo pipefail

PROJECT_DIR="$(cd "$(dirname "$0")" && pwd)"
APP_NAME="AgentTokenMonitor"
RUST_BIN="agent-token-monitor"
APP_BUNDLE="/Applications/${APP_NAME}.app"
CONTENTS_DIR="${APP_BUNDLE}/Contents"
MACOS_DIR="${CONTENTS_DIR}/MacOS"
RESOURCES_DIR="${CONTENTS_DIR}/Resources"
BUILD_TMP="$(mktemp -d)"
trap 'rm -rf "$BUILD_TMP"' EXIT

echo "[1/6] Building Rust release binary..."
(cd "${PROJECT_DIR}" && cargo build --release)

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

echo "[3/6] Stopping any running ${APP_NAME} instance..."
pkill -x "${APP_NAME}" >/dev/null 2>&1 || true
pkill -f "${APP_BUNDLE}/Contents/Resources/${RUST_BIN}" >/dev/null 2>&1 || true
sleep 0.5

echo "[4/6] Preparing ${APP_BUNDLE}..."
rm -rf "${APP_BUNDLE}"
mkdir -p "${MACOS_DIR}" "${RESOURCES_DIR}"

echo "[5/6] Compiling ${APP_NAME} wrapper & bundling Rust binary..."
swiftc -O -parse-as-library \
  "${PROJECT_DIR}/macos/AgentTokenMonitorApp.swift" \
  -framework Cocoa \
  -framework WebKit \
  -framework UniformTypeIdentifiers \
  -o "${MACOS_DIR}/${APP_NAME}"

cp "${PROJECT_DIR}/target/release/${RUST_BIN}" "${RESOURCES_DIR}/${RUST_BIN}"
cp "${BUILD_TMP}/AppIcon.icns" "${RESOURCES_DIR}/AppIcon.icns"
chmod +x "${RESOURCES_DIR}/${RUST_BIN}"

cat > "${CONTENTS_DIR}/Info.plist" <<'PLIST'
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
  <string>0.1.0</string>
  <key>CFBundleVersion</key>
  <string>1</string>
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

echo "[6/6] Codesigning & launching..."
codesign --force --deep --sign - "${APP_BUNDLE}"
touch "${APP_BUNDLE}"
open "${APP_BUNDLE}"
echo "Done: ${APP_BUNDLE}"
