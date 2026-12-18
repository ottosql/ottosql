//! Quitting from the Dock, at logout or at shutdown asks about staged edits,
//! as ⌘Q does (WIN-6). macOS asks an app whether it may quit by calling its
//! delegate's `applicationShouldTerminate:`; winit's delegate (0.30) has no
//! such method, so macOS used to quit at once and staged edits were lost. One
//! is added to it at launch (decided 2026-12-11): with nothing staged it
//! answers "now" and the app quits as before, so a logout isn't held up for
//! nothing; with edits staged it answers "not yet" and the app runs its own
//! Quit, which asks each window holding them in turn. At logout macOS then
//! says the app cancelled it, as it does for TextEdit with unsaved documents.
//!
//! What the delegate reads and sets lives in the egui context, so each app,
//! and each test's, keeps its own.

use egui::{Context, Id};

/// macOS's answer, from the app.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Reply {
    /// Quit now: nothing's staged, or the app's own Quit has finished asking.
    Now,
    /// Not yet: the app asks about its staged edits first.
    NotYet,
}

/// What macOS asking to quit gets, given whether the app's own Quit has
/// finished asking and how many edits the windows hold.
pub fn reply(allowed: bool, staged: usize) -> Reply {
    if allowed || staged == 0 { Reply::Now } else { Reply::NotYet }
}

fn id(what: &str) -> Id {
    Id::unique(("ottosql-quit-hook", what))
}

/// How many edits the windows hold now; the app tells it each pass.
pub fn set_staged(ctx: &Context, staged: usize) {
    ctx.data_mut(|d| d.insert_temp(id("staged"), staged));
}

/// The app's own Quit has asked, and the app is ending: macOS may quit it.
pub fn allow(ctx: &Context) {
    ctx.data_mut(|d| d.insert_temp(id("allowed"), true));
}

/// Whether macOS asked to quit, and was told "not yet", since this was last
/// asked: the app then runs its own Quit.
pub fn take_asked(ctx: &Context) -> bool {
    ctx.data_mut(|d| d.remove_temp::<bool>(id("asked")).unwrap_or(false))
}

/// macOS asking to quit: answered, and, when it's "not yet", the app told to
/// run its own Quit on its next pass.
pub fn ask(ctx: &Context) -> Reply {
    let (allowed, staged) = ctx.data(|d| {
        (d.get_temp::<bool>(id("allowed")).unwrap_or(false), d.get_temp::<usize>(id("staged")).unwrap_or(0))
    });
    let answer = reply(allowed, staged);
    if answer == Reply::NotYet {
        ctx.data_mut(|d| d.insert_temp(id("asked"), true));
        ctx.request_repaint();
    }
    answer
}

/// The context the delegate answers for: the app's, set at launch.
#[cfg(target_os = "macos")]
static CONTEXT: std::sync::OnceLock<Context> = std::sync::OnceLock::new();

/// Gives winit's application delegate an `applicationShouldTerminate:`.
/// Call once the event loop is running (eframe's creation callback), when the
/// delegate's class is registered.
#[cfg(target_os = "macos")]
pub fn install(ctx: &Context) {
    use objc2::ffi;
    use objc2::runtime::{AnyClass, AnyObject, Imp, Sel};
    use objc2::sel;

    // NSApplicationTerminateReply: NSTerminateCancel, NSTerminateNow.
    const CANCEL: usize = 0;
    const NOW: usize = 1;

    extern "C-unwind" fn should_terminate(
        _this: *mut AnyObject,
        _cmd: Sel,
        _sender: *mut AnyObject,
    ) -> usize {
        match CONTEXT.get().map(ask) {
            Some(Reply::NotYet) => CANCEL,
            Some(Reply::Now) | None => NOW,
        }
    }

    if CONTEXT.set(ctx.clone()).is_err() {
        return;
    }
    let Some(class) = AnyClass::get(c"WinitApplicationDelegate") else {
        eprintln!(
            "OttoSQL: winit's application delegate isn't there; quitting from the Dock won't ask first"
        );
        return;
    };
    let method = should_terminate as extern "C-unwind" fn(*mut AnyObject, Sel, *mut AnyObject) -> usize;
    // SAFETY: the runtime calls it with the arguments and return type the
    // encoding gives (an NSUInteger from self, _cmd and the sender), which
    // `should_terminate` takes; `Imp` is the runtime's untyped function pointer.
    let added = unsafe {
        let imp: Imp = std::mem::transmute::<_, Imp>(method);
        ffi::class_addMethod(
            class as *const AnyClass as *mut AnyClass,
            sel!(applicationShouldTerminate:),
            imp,
            c"Q@:@".as_ptr(),
        )
    };
    if !added.as_bool() {
        eprintln!(
            "OttoSQL: winit's application delegate answers applicationShouldTerminate: itself; quitting from \
             the Dock won't ask first"
        );
    }
}

#[cfg(not(target_os = "macos"))]
pub fn install(_ctx: &Context) {}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn macos_asking_to_quit_waits_only_for_staged_edits() {
        assert_eq!(reply(false, 0), Reply::Now, "nothing staged: as before, at once");
        assert_eq!(reply(false, 3), Reply::NotYet);
        assert_eq!(reply(true, 3), Reply::Now, "the app's own Quit has asked");

        let ctx = Context::default();
        assert_eq!(ask(&ctx), Reply::Now);
        assert!(!take_asked(&ctx));
        set_staged(&ctx, 2);
        assert_eq!(ask(&ctx), Reply::NotYet);
        assert!(take_asked(&ctx), "the app runs its own Quit");
        assert!(!take_asked(&ctx), "once");
        allow(&ctx);
        assert_eq!(ask(&ctx), Reply::Now);
        assert!(!take_asked(&ctx));
    }
}
