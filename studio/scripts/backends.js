// Field labels avoid engine jargon; the `name` keys are the runner's arguments.
const BACKEND_FIELDS = {
  start_android: [
    ["avd", "Emulator name (AVD)", "MobileRunner"],
    ["read_only", "Open as a temporary copy (changes are not saved)", false],
  ],
  attach_android: [["serial", "Device serial (from adb devices)", "emulator-5554"]],
  start_ios: [["x86sim", "Prepared x86Sim phone name", ""]],
  isim: [],
  boot_vphone: [
    ["path", "VM folder (contains Disk.img)", ""],
    ["port", "Display port (optional)", ""],
  ],
  attach_vphone: [
    ["endpoint", "Display endpoint (QMP)", "tcp:127.0.0.1:4455"],
    [
      "control",
      "Control channel (optional · vsock CID, port, or tcp:/unix:)",
      "",
    ],
  ],
  connect_ios: [
    ["device", "iPhone or Simulator model", "iPhone 16"],
    ["bundle_id", "App bundle ID (optional)", ""],
    ["udid", "UDID (needed for a physical iPhone)", ""],
    ["wda_local_port", "WebDriverAgent port (optional)", ""],
    ["mjpeg_server_port", "Video stream port (optional · MJPEG)", ""],
    ["platform_version", "iOS version", "", "18.5"],
    ["preinstalled_wda_bundle_id", "WebDriverAgent bundle ID (without .xctrunner)", "", "com.example.WebDriverAgentRunner"],
  ],
};
// What each start method is called in the New device sheet: [title, secondary text].
const BACKEND_COPY = {
  start_android: ["Start an emulator by name", "Android emulator · AVD"],
  attach_android: ["Connect over USB or ADB", "Android phone or emulator · ADB"],
  boot_vphone: ["Start an iPhone VM from a folder", "iPhone VM · vphone"],
  start_ios: ["Start an iPhone simulator", "Prepared phone · x86Sim"],
  isim: ["Run an iOS compatibility check", "Not real iOS · isim"],
  attach_vphone: ["Attach to a running iPhone VM", "Running VM · vphone QMP"],
  connect_ios: ["Connect an iPhone with Appium", "Local or remote server · Appium XCUITest"],
};
