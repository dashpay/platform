require "json"

package = JSON.parse(File.read(File.join(__dir__, "package.json")))

# One pod holds the module glue (ios/*), the SwiftDashSDK sources and the
# DashSDKFFI static-library xcframework. The last two are not in git:
# scripts/prepare-ios.mjs places them under ios/vendor/ when the npm package
# is packed (see the README).
Pod::Spec.new do |s|
  s.name         = "react-native-sdk"
  s.version      = package["version"]
  s.summary      = package["description"]
  s.homepage     = package["homepage"]
  s.license      = package["license"]
  s.authors      = "Dash Core Group"
  s.source       = { :git => "https://github.com/dashpay/platform.git", :tag => "v#{s.version}" }

  # The SwiftDashSDK target's settings (packages/swift-sdk/Package.swift).
  s.platforms     = { :ios => "18.0" }
  s.swift_version = "6.0"
  # The vendored sources keep their SwiftPM module name, so host code can
  # `import SwiftDashSDK` as it would with the Swift package.
  s.module_name   = "SwiftDashSDK"

  s.source_files = [
    "ios/*.{h,m,mm,swift}",
    "ios/vendor/SwiftDashSDK/**/*.swift",
  ]
  # The module's Objective-C++ header imports the codegen spec, which is C++
  # only. Kept out of the umbrella header, so the Swift half of the module
  # does not import it.
  s.private_header_files = "ios/*.h"
  s.resource_bundles = {
    "SwiftDashSDKPrivacy" => ["ios/vendor/SwiftDashSDK/PrivacyInfo.xcprivacy"],
  }
  s.frameworks          = "SystemConfiguration"
  s.vendored_frameworks = "ios/vendor/DashSDKFFI.xcframework"

  # React Native's helper adds React-Core, the codegen output and the new
  # architecture settings a Turbo Module needs.
  install_modules_dependencies(s)
end
