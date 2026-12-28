// Autolinking entry for React Native hosts. The Android module class is
// named here so the Android implementation has a fixed name to provide.
module.exports = {
  dependency: {
    platforms: {
      android: {
        packageImportPath: 'import org.dashfoundation.shielded.reactnative.DashShieldedPackage;',
        packageInstance: 'new DashShieldedPackage()',
      },
      ios: {},
    },
  },
};
