import UIKit
import React
import React_RCTAppDelegate
import ReactAppDependencyProvider

@main
class AppDelegate: UIResponder, UIApplicationDelegate {
  var window: UIWindow?

  var reactNativeDelegate: ReactNativeDelegate?
  var reactNativeFactory: RCTReactNativeFactory?
  var launchOptions: [UIApplication.LaunchOptionsKey: Any]?

  func application(
    _ application: UIApplication,
    didFinishLaunchingWithOptions launchOptions: [UIApplication.LaunchOptionsKey: Any]? = nil
  ) -> Bool {
    let delegate = ReactNativeDelegate()
    let factory = RCTReactNativeFactory(delegate: delegate)
    delegate.dependencyProvider = RCTAppDependencyProvider()

    reactNativeDelegate = delegate
    reactNativeFactory = factory
    self.launchOptions = launchOptions

    // SceneDelegate makes the window and starts React Native in it: since the
    // iOS 27 SDK, UIKit stops an app at launch when it does not adopt the
    // scene lifecycle.
    return true
  }
}

class SceneDelegate: UIResponder, UIWindowSceneDelegate {
  var window: UIWindow?

  func scene(
    _ scene: UIScene,
    willConnectTo session: UISceneSession,
    options connectionOptions: UIScene.ConnectionOptions
  ) {
    guard let windowScene = scene as? UIWindowScene,
          let appDelegate = UIApplication.shared.delegate as? AppDelegate,
          let factory = appDelegate.reactNativeFactory
    else {
      // Without this the scene stays blank with nothing in the log.
      NSLog("SceneDelegate: no window scene, AppDelegate or React Native factory; React Native not started")
      return
    }

    let window = UIWindow(windowScene: windowScene)
    self.window = window
    // React Native 0.86's LogBox makes the app delegate's window key again
    // when it hides, so that window must be this one.
    appDelegate.window = window

    // The app's Documents folder, for the paths the JavaScript side suggests
    // (the shielded store of configureShielded). The JavaScript side has no
    // other way to learn it without a file system module.
    let documents = FileManager.default.urls(for: .documentDirectory, in: .userDomainMask).first?.path ?? ""

    factory.startReactNative(
      withModuleName: "DashSdkExample",
      in: window,
      initialProperties: ["filesDirectory": documents],
      launchOptions: Self.reactLaunchOptions(
        appLaunchOptions: appDelegate.launchOptions,
        connectionOptions: connectionOptions
      )
    )
  }

  /// The launch options React Native reads, for example in
  /// Linking.getInitialURL. Under the scene lifecycle UIKit gives the launch
  /// URL and user activity to the scene's connection options, not to the app
  /// delegate's launch options, so this adds them to those under the keys
  /// React Native looks for, as React Native 0.88's
  /// RCTConvertConnectionOptionsToLaunchOptions does.
  private static func reactLaunchOptions(
    appLaunchOptions: [UIApplication.LaunchOptionsKey: Any]?,
    connectionOptions: UIScene.ConnectionOptions
  ) -> [UIApplication.LaunchOptionsKey: Any] {
    var launchOptions = appLaunchOptions ?? [:]
    if let urlContext = connectionOptions.urlContexts.first {
      launchOptions[.url] = urlContext.url
    }
    if let userActivity = connectionOptions.userActivities.first {
      let userActivityDictionary: [String: Any] = [
        UIApplication.LaunchOptionsKey.userActivityType.rawValue: userActivity.activityType,
        // UIKit exports no constant for this key; React Native spells it out too.
        "UIApplicationLaunchOptionsUserActivityKey": userActivity,
      ]
      launchOptions[.userActivityDictionary] = userActivityDictionary
    }
    return launchOptions
  }
}

class ReactNativeDelegate: RCTDefaultReactNativeFactoryDelegate {
  override func sourceURL(for bridge: RCTBridge) -> URL? {
    self.bundleURL()
  }

  override func bundleURL() -> URL? {
#if DEBUG
    RCTBundleURLProvider.sharedSettings().jsBundleURL(forBundleRoot: "index")
#else
    Bundle.main.url(forResource: "main", withExtension: "jsbundle")
#endif
  }
}
