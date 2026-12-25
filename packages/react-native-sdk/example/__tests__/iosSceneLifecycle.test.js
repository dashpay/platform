/**
 * The iOS app adopts the UIScene lifecycle: since the iOS 27 SDK, UIKit stops
 * an app built with it at launch when the app does not. These read the app's
 * Info.plist and AppDelegate.swift, so they run without Xcode or a simulator.
 *
 * @format
 */

const fs = require('fs');
const path = require('path');

const IOS_APP = path.join(__dirname, '..', 'ios', 'DashSdkExample');
const infoPlist = fs.readFileSync(path.join(IOS_APP, 'Info.plist'), 'utf8');
const appDelegate = fs.readFileSync(
  path.join(IOS_APP, 'AppDelegate.swift'),
  'utf8',
);

const unescapeXml = text =>
  text
    .replace(/&lt;/g, '<')
    .replace(/&gt;/g, '>')
    .replace(/&quot;/g, '"')
    .replace(/&apos;/g, "'")
    .replace(/&amp;/g, '&');

// The XML property list subset Info.plist uses: dict, array, key, string,
// integer, true and false. Returns the root dict as an object.
const parsePlist = xml => {
  const root = xml.slice(
    xml.indexOf('<dict>'),
    xml.lastIndexOf('</dict>') + '</dict>'.length,
  );
  const tokens = [];
  for (const match of root.matchAll(/<(\/?)([A-Za-z]+)(\/?)>|([^<]+)/g)) {
    if (match[4] !== undefined) {
      if (match[4].trim()) {
        tokens.push({ text: unescapeXml(match[4]) });
      }
    } else {
      tokens.push({
        name: match[2],
        close: match[1] === '/',
        empty: match[3] === '/',
      });
    }
  }
  let position = 0;
  const text = () =>
    tokens[position].text !== undefined ? tokens[position++].text : '';
  const value = () => {
    const open = tokens[position++];
    if (open.name === 'true' || open.name === 'false') {
      return open.name === 'true';
    }
    if (open.empty) {
      return { dict: {}, array: [] }[open.name] ?? '';
    }
    if (open.name === 'dict') {
      const dict = {};
      while (!tokens[position].close) {
        position += 1; // <key>
        const key = text();
        position += 1; // </key>
        dict[key] = value();
      }
      position += 1; // </dict>
      return dict;
    }
    if (open.name === 'array') {
      const list = [];
      while (!tokens[position].close) {
        list.push(value());
      }
      position += 1; // </array>
      return list;
    }
    const scalar = text();
    position += 1; // </string>, </integer>
    return scalar;
  };
  return value();
};

// The body of `class <name>`, from its opening brace to the matching one.
const classBody = (source, name) => {
  const declaration = new RegExp(`\\bclass\\s+${name}\\b[^{]*\\{`).exec(
    source,
  );
  if (!declaration) {
    return null;
  }
  const start = declaration.index + declaration[0].length;
  let depth = 1;
  for (let index = start; index < source.length; index += 1) {
    if (source[index] === '{') {
      depth += 1;
    } else if (source[index] === '}') {
      depth -= 1;
      if (depth === 0) {
        return source.slice(start, index);
      }
    }
  }
  return null;
};

const info = parsePlist(infoPlist);
const manifest = info.UIApplicationSceneManifest;
const applicationScenes =
  manifest?.UISceneConfigurations?.UIWindowSceneSessionRoleApplication ?? [];
const sceneDelegateName = (applicationScenes[0]?.UISceneDelegateClassName ?? '')
  .split('.')
  .pop();

test('should read the plist the app ships', () => {
  expect(info.CFBundleIdentifier).toBe('$(PRODUCT_BUNDLE_IDENTIFIER)');
  expect(info.RCTNewArchEnabled).toBe(true);
  expect(info.UIRequiredDeviceCapabilities).toEqual(['arm64']);
});

test('should declare one application scene, without a storyboard', () => {
  expect(manifest).toBeDefined();
  // React Native supports one scene: a second one would start nothing.
  expect(manifest.UIApplicationSupportsMultipleScenes).toBe(false);
  expect(applicationScenes).toHaveLength(1);
  expect(applicationScenes[0].UISceneDelegateClassName).toBe(
    '$(PRODUCT_MODULE_NAME).SceneDelegate',
  );
  // React Native makes the root view controller; a storyboard would replace it.
  expect(applicationScenes[0].UISceneStoryboardFile).toBeUndefined();
});

test('should define the scene delegate the plist names, as a window scene delegate', () => {
  const declaration = new RegExp(
    `\\bclass\\s+${sceneDelegateName}\\s*:[^{]*\\bUIWindowSceneDelegate\\b`,
  );
  expect(sceneDelegateName).toBe('SceneDelegate');
  expect(appDelegate).toMatch(declaration);
});

test('should start React Native from the scene, in a window made from it, with the filesDirectory prop', () => {
  const sceneDelegate = classBody(appDelegate, sceneDelegateName);
  expect(sceneDelegate).not.toBeNull();
  expect(sceneDelegate).toMatch(/\bwillConnectTo\b/);
  expect(sceneDelegate).toMatch(/UIWindow\(\s*windowScene:/);
  expect(sceneDelegate).toMatch(/\.startReactNative\(/);
  expect(sceneDelegate).toMatch(/initialProperties:\s*\["filesDirectory":/);
  // The launch URL and user activity reach the scene, not the app delegate:
  // React Native reads them from its launch options (Linking.getInitialURL).
  expect(sceneDelegate).toMatch(/\.urlContexts\b/);
  expect(sceneDelegate).toMatch(/\.userActivities\b/);
  expect(sceneDelegate).toMatch(/launchOptions\[\.url\]\s*=/);
  expect(sceneDelegate).toMatch(/launchOptions\[\.userActivityDictionary\]\s*=/);
  expect(sceneDelegate).toMatch(/launchOptions:\s*Self\.reactLaunchOptions\(/);
  // React Native 0.86's LogBox makes the app delegate's window key again.
  expect(sceneDelegate).toMatch(/appDelegate\.window\s*=\s*window\b/);
});

test('should make no window outside the scene', () => {
  expect(appDelegate).not.toMatch(/UIWindow\(\s*frame:/);
  expect(appDelegate).not.toMatch(/UIScreen\.main/);
  expect(classBody(appDelegate, 'AppDelegate')).not.toMatch(
    /\.startReactNative\(/,
  );
});
