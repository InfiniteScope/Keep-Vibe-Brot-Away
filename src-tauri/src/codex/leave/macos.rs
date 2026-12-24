//! AppKit can terminate the application from the Dock without sending
//! Tauri's ExitRequested. Intercept that decision before WillTerminate.
use std::ffi::CString;
use std::sync::{Arc, OnceLock, Weak};

use super::{AppState, request_native_exit};
use objc2::encode::Encode;
use objc2::runtime::{AnyClass, AnyObject, Imp, Sel};
use objc2::{MainThreadMarker, ffi, sel};
use objc2_app_kit::{NSApplication, NSApplicationTerminateReply as Reply};

static STATE: OnceLock<Weak<AppState>> = OnceLock::new();

type ShouldTerminate = extern "C-unwind" fn(*mut AnyObject, Sel, *mut NSApplication) -> Reply;

extern "C-unwind" fn should_terminate(_: *mut AnyObject, _: Sel, _: *mut NSApplication) -> Reply {
    std::panic::catch_unwind(|| {
        if STATE.get().and_then(Weak::upgrade).is_none_or(request_native_exit) { Reply::TerminateNow } else { Reply::TerminateCancel }
    })
    .unwrap_or(Reply::TerminateCancel)
}

fn add_callback(class: &AnyClass) -> anyhow::Result<()> {
    let selector = sel!(applicationShouldTerminate:);
    // Never replace another delegate's implementation, including an inherited one.
    anyhow::ensure!(class.instance_method(selector).is_none(), "应用代理已提供退出回调。");
    let types = CString::new(format!("{}@:@", Reply::ENCODING))?;
    // SAFETY: The selector takes self, _cmd and NSApplication*, returning
    // NSApplicationTerminateReply (NSUInteger). Only the runtime erases the
    // function signature. The implementation lives for the process lifetime.
    let installed = unsafe {
        let callback = std::mem::transmute::<ShouldTerminate, Imp>(should_terminate);
        ffi::class_addMethod(std::ptr::from_ref(class).cast_mut(), selector, callback, types.as_ptr())
    };
    anyhow::ensure!(installed.as_bool(), "无法注册应用退出回调。");
    Ok(())
}

pub(crate) fn install(state: &Arc<AppState>) -> anyhow::Result<()> {
    let main = MainThreadMarker::new().ok_or_else(|| anyhow::anyhow!("应用退出保护需要主线程。"))?;
    let delegate = NSApplication::sharedApplication(main).delegate().ok_or_else(|| anyhow::anyhow!("应用代理未就绪。"))?;
    let object: &AnyObject = (*delegate).as_ref();
    let class = object.class();
    anyhow::ensure!(class.name() == c"TaoAppDelegateParent", "无法识别应用代理。");
    anyhow::ensure!(STATE.set(Arc::downgrade(state)).is_ok(), "应用退出保护已启用。");
    add_callback(class)
}

#[cfg(test)]
mod tests {
    use super::*;
    use objc2::runtime::ClassBuilder;

    #[test]
    fn native_quit_selector_has_the_appkit_signature_and_preserves_existing_handlers() {
        let delegate = ClassBuilder::new(c"KVBAQuitTestDelegate", objc2::class!(NSObject)).unwrap().register();
        let selector = sel!(applicationShouldTerminate:);
        add_callback(delegate).unwrap();
        delegate.verify_sel::<(&NSApplication,), Reply>(selector).unwrap();
        // Use an inert NSObject subclass, never terminate the test host.
        // SAFETY: this class inherits +new. The callback ignores the sender
        // and returns the native reply type checked above.
        let object: objc2::rc::Retained<AnyObject> = unsafe { objc2::msg_send![delegate, new] };
        let sender = std::ptr::null_mut::<NSApplication>();
        let reply: Reply = unsafe { objc2::msg_send![&*object, applicationShouldTerminate: sender] };
        assert_eq!(reply, Reply::TerminateNow);
        assert!(add_callback(delegate).is_err());
        let child = ClassBuilder::new(c"KVBAQuitTestChild", delegate).unwrap().register();
        assert!(add_callback(child).is_err());
        child.verify_sel::<(&NSApplication,), Reply>(selector).unwrap();
    }
}
