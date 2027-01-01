//! The JNI interface, for Kotlin. It converts arguments and results and nothing else.
//!
//! The functions are the static methods of `DashShieldedLibrary` in the React Native package
//! (`packages/react-native-shielded`), which must be built from the same source: the names are looked
//! up at the first call, and nothing checks that the parameters match.
//!
//! Every method answers a `String[2]`: null and the result as JSON, or the class of the failure and
//! its reason in words. See [`Answer`].

use std::ffi::CStr;
use std::ptr;

use jni::objects::{JClass, JString};
use jni::sys::{jboolean, jlong, jobjectArray, jsize, JNI_TRUE};
use jni::JNIEnv;
use zeroize::Zeroizing;

use crate::answer::Answer;
use crate::api::{self, Arguments};

/// A Java string, strictly: `JNIEnv::get_string` turns text that is not valid into other text.
fn text(env: &mut JNIEnv, text: &JString) -> Result<String, String> {
    let java = match env.get_string(text) {
        Ok(java) => java,
        Err(_) => {
            // The virtual machine may have thrown, for lack of memory. Nothing else may be asked of
            // it before that is cleared, and the refusal below says what it means for a payment.
            let _ = env.exception_clear();
            return Err("an argument is missing or could not be read".into());
        }
    };
    cesu8::from_java_cesu8(java.to_bytes())
        .map(|text| text.into_owned())
        // Without the text, which may be the mnemonic.
        .map_err(|_| "an argument is not valid text".into())
}

fn secret(env: &mut JNIEnv, secret: &JString) -> Result<Zeroizing<String>, String> {
    text(env, secret).map(Zeroizing::new)
}

/// An unsigned 32-bit number, which Java has no type for.
fn number(number: jlong) -> Result<u32, String> {
    u32::try_from(number).map_err(|_| format!("{number} is not from 0 to {}", u32::MAX))
}

/// Gather the arguments of a call, or the first one that did not convert.
fn read<T>(env: &mut JNIEnv, read: impl FnOnce(&mut JNIEnv) -> Arguments<T>) -> Arguments<T> {
    read(env)
}

/// Null, with a Java exception pending, when the virtual machine has no room for the answer.
fn answer(env: &mut JNIEnv, answer: impl Into<Answer>) -> jobjectArray {
    let Answer { code, text } = answer.into();
    let build = |env: &mut JNIEnv| {
        let answer = env.new_object_array(2, "java/lang/String", JString::default())?;
        if let Some(code) = code.and_then(|code: &CStr| code.to_str().ok()) {
            let code = env.new_string(code)?;
            env.set_object_array_element(&answer, 0 as jsize, code)?;
        }
        let text = env.new_string(&*text)?;
        env.set_object_array_element(&answer, 1 as jsize, text)?;
        Ok::<_, jni::errors::Error>(answer.into_raw())
    };
    build(env).unwrap_or(ptr::null_mut())
}

/// Names a function as the static method `$method` of the Kotlin object.
macro_rules! library {
    ($(
        $(#[$doc:meta])*
        fn $method:ident($env:ident $(, $argument:ident: $kind:ty)*) $(-> $result:ty)? $body:block
    )*) => {$(
        $(#[$doc])*
        #[no_mangle]
        #[allow(non_snake_case)]
        pub extern "system" fn $method<'local>(
            mut $env: JNIEnv<'local>,
            _class: JClass<'local>,
            $($argument: $kind),*
        ) $(-> $result)? {
            let $env = &mut $env;
            $body
        }
    )*};
}

library! {
    fn Java_org_dashfoundation_shielded_reactnative_DashShieldedLibrary_hostNew(_env) -> jlong {
        // Counted up from 1.
        api::host_new() as jlong
    }

    fn Java_org_dashfoundation_shielded_reactnative_DashShieldedLibrary_hostAbandon(_env, host: jlong) {
        api::host_abandon(host as u64);
    }

    fn Java_org_dashfoundation_shielded_reactnative_DashShieldedLibrary_setDocumentDirectory(env, path: JString<'local>) -> jobjectArray {
        let path = text(env, &path);
        answer(env, api::set_document_directory(path))
    }

    fn Java_org_dashfoundation_shielded_reactnative_DashShieldedLibrary_initialize(
        env, host: jlong, mnemonic_seed: JString<'local>, account: jlong, alias: JString<'local>,
        network: JString<'local>, default_host: JString<'local>, default_port: jlong
    ) -> jobjectArray {
        let arguments = read(env, |env| Ok((
            secret(env, &mnemonic_seed)?,
            number(account)?,
            text(env, &alias)?,
            text(env, &network)?,
            text(env, &default_host)?,
            number(default_port)?,
        )));
        answer(env, api::initialize(host as u64, arguments))
    }

    fn Java_org_dashfoundation_shielded_reactnative_DashShieldedLibrary_stop(env, host: jlong, alias: JString<'local>) -> jobjectArray {
        let alias = text(env, &alias);
        answer(env, api::stop(host as u64, alias))
    }

    fn Java_org_dashfoundation_shielded_reactnative_DashShieldedLibrary_startSync(env, host: jlong, alias: JString<'local>) -> jobjectArray {
        let alias = text(env, &alias);
        answer(env, api::start_sync(host as u64, alias))
    }

    fn Java_org_dashfoundation_shielded_reactnative_DashShieldedLibrary_stopSync(env, host: jlong, alias: JString<'local>) -> jobjectArray {
        let alias = text(env, &alias);
        answer(env, api::stop_sync(host as u64, alias))
    }

    fn Java_org_dashfoundation_shielded_reactnative_DashShieldedLibrary_deriveShieldedAddress(env, host: jlong, alias: JString<'local>) -> jobjectArray {
        let alias = text(env, &alias);
        answer(env, api::derive_shielded_address(host as u64, alias))
    }

    fn Java_org_dashfoundation_shielded_reactnative_DashShieldedLibrary_platformReceiveAddress(
        env, host: jlong, alias: JString<'local>, account: jlong
    ) -> jobjectArray {
        let arguments = read(env, |env| Ok((text(env, &alias)?, number(account)?)));
        answer(env, api::platform_receive_address(host as u64, arguments))
    }

    fn Java_org_dashfoundation_shielded_reactnative_DashShieldedLibrary_poll(env, host: jlong, alias: JString<'local>) -> jobjectArray {
        let alias = text(env, &alias);
        answer(env, api::poll(host as u64, alias))
    }

    fn Java_org_dashfoundation_shielded_reactnative_DashShieldedLibrary_proposeTransfer(
        env, host: jlong, alias: JString<'local>, amount_credits: JString<'local>,
        to_address: JString<'local>, memo: JString<'local>
    ) -> jobjectArray {
        let arguments = read(env, |env| {
            let memo = match memo.is_null() {
                true => None,
                false => Some(text(env, &memo)?),
            };
            Ok((text(env, &alias)?, text(env, &amount_credits)?, text(env, &to_address)?, memo))
        });
        answer(env, api::propose_transfer(host as u64, arguments))
    }

    fn Java_org_dashfoundation_shielded_reactnative_DashShieldedLibrary_createTransfer(
        env, host: jlong, alias: JString<'local>, proposal_id: JString<'local>,
        mnemonic_seed: JString<'local>
    ) -> jobjectArray {
        let arguments = read(env, |env| Ok((
            text(env, &alias)?,
            text(env, &proposal_id)?,
            secret(env, &mnemonic_seed)?,
        )));
        answer(env, api::create_transfer(host as u64, arguments))
    }

    fn Java_org_dashfoundation_shielded_reactnative_DashShieldedLibrary_transferHold(env, host: jlong, alias: JString<'local>) -> jobjectArray {
        let alias = text(env, &alias);
        answer(env, api::transfer_hold(host as u64, alias))
    }

    fn Java_org_dashfoundation_shielded_reactnative_DashShieldedLibrary_releaseTransferHold(
        env, host: jlong, alias: JString<'local>, account: jlong, txid: JString<'local>,
        acknowledge_possible_execution: jboolean
    ) -> jobjectArray {
        let arguments = read(env, |env| Ok((
            text(env, &alias)?,
            number(account)?,
            text(env, &txid)?,
            acknowledge_possible_execution == JNI_TRUE,
        )));
        answer(env, api::release_transfer_hold(host as u64, arguments))
    }

    fn Java_org_dashfoundation_shielded_reactnative_DashShieldedLibrary_releaseUnreadableTransferHold(
        env, host: jlong, alias: JString<'local>, acknowledge_possible_execution: jboolean
    ) -> jobjectArray {
        let arguments = read(env, |env| Ok((
            text(env, &alias)?,
            acknowledge_possible_execution == JNI_TRUE,
        )));
        answer(env, api::release_unreadable_transfer_hold(host as u64, arguments))
    }

    fn Java_org_dashfoundation_shielded_reactnative_DashShieldedLibrary_unshield(
        env, host: jlong, alias: JString<'local>, to_address: JString<'local>,
        amount_credits: JString<'local>, mnemonic_seed: JString<'local>
    ) -> jobjectArray {
        let arguments = read(env, |env| Ok((
            text(env, &alias)?,
            text(env, &to_address)?,
            text(env, &amount_credits)?,
            secret(env, &mnemonic_seed)?,
        )));
        answer(env, api::unshield(host as u64, arguments))
    }

    fn Java_org_dashfoundation_shielded_reactnative_DashShieldedLibrary_shieldedWithdraw(
        env, host: jlong, alias: JString<'local>, to_core_address: JString<'local>,
        amount_credits: JString<'local>, core_fee_per_byte: jlong, mnemonic_seed: JString<'local>
    ) -> jobjectArray {
        let arguments = read(env, |env| Ok((
            text(env, &alias)?,
            text(env, &to_core_address)?,
            text(env, &amount_credits)?,
            number(core_fee_per_byte)?,
            secret(env, &mnemonic_seed)?,
        )));
        answer(env, api::shielded_withdraw(host as u64, arguments))
    }

    fn Java_org_dashfoundation_shielded_reactnative_DashShieldedLibrary_isValidAddress(
        env, address: JString<'local>, network: JString<'local>
    ) -> jobjectArray {
        let arguments = read(env, |env| Ok((text(env, &address)?, text(env, &network)?)));
        answer(env, api::is_valid_address(arguments))
    }

    fn Java_org_dashfoundation_shielded_reactnative_DashShieldedLibrary_deriveViewingKey(
        env, mnemonic_seed: JString<'local>, network: JString<'local>
    ) -> jobjectArray {
        let arguments = read(env, |env| Ok((secret(env, &mnemonic_seed)?, text(env, &network)?)));
        answer(env, api::derive_viewing_key(arguments))
    }

    fn Java_org_dashfoundation_shielded_reactnative_DashShieldedLibrary_deriveShieldedAddressFromSeed(
        env, mnemonic_seed: JString<'local>, network: JString<'local>, account: jlong
    ) -> jobjectArray {
        let arguments = read(env, |env| Ok((
            secret(env, &mnemonic_seed)?,
            text(env, &network)?,
            number(account)?,
        )));
        answer(env, api::derive_shielded_address_from_seed(arguments))
    }

    fn Java_org_dashfoundation_shielded_reactnative_DashShieldedLibrary_warmUpProver(env) -> jobjectArray {
        answer(env, api::warm_up_prover())
    }

    fn Java_org_dashfoundation_shielded_reactnative_DashShieldedLibrary_isProverReady(env) -> jobjectArray {
        answer(env, api::is_prover_ready())
    }
}
