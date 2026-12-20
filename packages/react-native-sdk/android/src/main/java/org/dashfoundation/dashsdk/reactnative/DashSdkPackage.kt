package org.dashfoundation.dashsdk.reactnative

import com.facebook.react.BaseReactPackage
import com.facebook.react.bridge.NativeModule
import com.facebook.react.bridge.ReactApplicationContext
import com.facebook.react.module.model.ReactModuleInfo
import com.facebook.react.module.model.ReactModuleInfoProvider

/**
 * Registers every Turbo Module of the package. Autolinking creates it
 * (`react-native.config.js`).
 */
class DashSdkPackage : BaseReactPackage() {
    /** One module: its name (the generated spec's `NAME`), its class and how to build it. */
    private class Module(
        val name: String,
        val type: Class<out NativeModule>,
        val create: (ReactApplicationContext) -> NativeModule,
    )

    /** Every module, one line each. A new area module adds its line here. */
    private val modules = listOf(
        Module(NativeDashSdkSpec.NAME, DashSdkModule::class.java, ::DashSdkModule),
        Module(NativeDashSdkWalletSpec.NAME, DashSdkWalletModule::class.java, ::DashSdkWalletModule),
        Module(NativeDashSdkSyncSpec.NAME, DashSdkSyncModule::class.java, ::DashSdkSyncModule),
        Module(NativeDashSdkDashPaySpec.NAME, DashSdkDashPayModule::class.java, ::DashSdkDashPayModule),
        Module(NativeDashSdkIdentitiesSpec.NAME, DashSdkIdentitiesModule::class.java, ::DashSdkIdentitiesModule),
        Module(NativeDashSdkContractsSpec.NAME, DashSdkContractsModule::class.java, ::DashSdkContractsModule),
        Module(NativeDashSdkVotingSpec.NAME, DashSdkVotingModule::class.java, ::DashSdkVotingModule),
        Module(NativeDashSdkAddressesSpec.NAME, DashSdkAddressesModule::class.java, ::DashSdkAddressesModule),
        Module(NativeDashSdkShieldedSpec.NAME, DashSdkShieldedModule::class.java, ::DashSdkShieldedModule),
        Module(NativeDashSdkNamesSpec.NAME, DashSdkNamesModule::class.java, ::DashSdkNamesModule),
        Module(NativeDashSdkPlatformSpec.NAME, DashSdkPlatformModule::class.java, ::DashSdkPlatformModule),
        Module(NativeDashSdkTokensSpec.NAME, DashSdkTokensModule::class.java, ::DashSdkTokensModule),
    )

    override fun getModule(name: String, reactContext: ReactApplicationContext): NativeModule? =
        modules.firstOrNull { it.name == name }?.create?.invoke(reactContext)

    override fun getReactModuleInfoProvider(): ReactModuleInfoProvider = ReactModuleInfoProvider {
        modules.associate { module ->
            module.name to ReactModuleInfo(
                name = module.name,
                className = module.type.name,
                canOverrideExistingModule = false,
                needsEagerInit = false,
                isCxxModule = false,
                isTurboModule = true,
            )
        }
    }
}
