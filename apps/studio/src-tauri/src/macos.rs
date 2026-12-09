//! macOS system quits through the quit flow (07 §2.2).
//!
//! The app menu's Quit (Cmd+Q) is the shell's own item and starts [`crate::quit::request`].
//! Every other quit on macOS is the `quit` Apple Event (`kCoreEventClass` / `kAEQuitApplication`):
//! Dock → Quit, the App Switcher, `osascript -e 'quit app …'`, `NSRunningApplication.terminate`
//! and loginwindow at logout / restart / shutdown. AppKit's own handler for it calls
//! `-[NSApplication terminate:]`, and tao (the event loop under Tauri) implements no
//! `applicationShouldTerminate:`, so the process would end through `applicationWillTerminate:`
//! with no `RunEvent::ExitRequested`: the quit flow never ran, the user was never asked, and
//! the engine this shell spawned was orphaned even with nothing live.
//!
//! [`install`] replaces that handler (public `NSAppleEventManager` API; the last handler set
//! for an event wins, and AppKit installs its own before `applicationDidFinishLaunching:`, which
//! precedes the Tauri `setup` hook that calls this). The handler suspends the event, so its
//! sender gets the real outcome, and hands it to [`crate::quit::system_quit`]:
//!
//! * an ordinary quit runs the same flow as Cmd+Q (the page's dialog, the native fallback,
//!   stop-or-keep). The reply is sent when the app exits ([`answer_pending`] from
//!   `RunEvent::Exit`), or with `userCanceledErr` when the user cancels.
//! * a session end (the event's `keyAEQuitReason` is a logout / restart / shutdown reason)
//!   stops the spawned engine without asking and exits (see `quit`'s module docs); the reply
//!   follows at exit, as `NSTerminateLater` + `replyToApplicationShouldTerminate:` would.
//!
//! The app's own exit (`AppHandle::exit`, after the flow decided) stops the event loop
//! (`-[NSApplication stop:]`), not `terminate:`, and sends no Apple Event, so it never comes
//! back here.

use std::cell::RefCell;

use objc2::rc::Retained;
use objc2::runtime::{NSObject, NSObjectProtocol};
use objc2::{DefinedClass as _, MainThreadMarker, MainThreadOnly, define_class, msg_send, sel};
use objc2_foundation::{
    NSAppleEventDescriptor, NSAppleEventManager, NSAppleEventManagerSuspensionID,
};
use tauri::AppHandle;

use crate::quit::{self, SystemQuit};

const fn four_cc(code: &[u8; 4]) -> u32 {
    u32::from_be_bytes(*code)
}

/// `kCoreEventClass`.
const CORE_EVENT_CLASS: u32 = four_cc(b"aevt");
/// `kAEQuitApplication`.
const QUIT_APPLICATION: u32 = four_cc(b"quit");
/// `keyAEQuitReason`.
const QUIT_REASON: u32 = four_cc(b"why?");
/// `keyErrorNumber`.
const ERROR_NUMBER: u32 = four_cc(b"errn");
/// `typeNull` (a reply descriptor when the sender asked for no reply).
const TYPE_NULL: u32 = four_cc(b"null");
/// `userCanceledErr`.
const USER_CANCELED: i32 = -128;

/// The handler object's state.
#[derive(Debug)]
struct Ivars {
    app: AppHandle,
}

define_class!(
    // SAFETY: NSObject has no subclassing requirements and `QuitEventHandler` has no `Drop`.
    #[unsafe(super(NSObject))]
    #[thread_kind = MainThreadOnly]
    #[name = "LuxStudioQuitEventHandler"]
    #[ivars = Ivars]
    struct QuitEventHandler;

    unsafe impl NSObjectProtocol for QuitEventHandler {}

    impl QuitEventHandler {
        /// The `NSAppleEventManager` handler selector: `- (void)handleQuitEvent:(NSAppleEventDescriptor *)event
        /// withReplyEvent:(NSAppleEventDescriptor *)reply`.
        #[unsafe(method(handleQuitEvent:withReplyEvent:))]
        fn handle_quit_event(&self, event: &NSAppleEventDescriptor, _reply: &NSAppleEventDescriptor) {
            let kind = SystemQuit::from_quit_reason(quit_reason(event));
            // Answered at exit or on cancel; a null id means there is nothing to answer.
            let id = NSAppleEventManager::sharedAppleEventManager().suspendCurrentAppleEvent();
            if !id.is_null() {
                PENDING.with(|p| p.borrow_mut().push(id));
            }
            quit::system_quit(&self.ivars().app, kind);
        }
    }
);

impl QuitEventHandler {
    fn new(mtm: MainThreadMarker, app: AppHandle) -> Retained<Self> {
        let this = Self::alloc(mtm).set_ivars(Ivars { app });
        // SAFETY: `init` of the NSObject superclass, on a freshly allocated instance.
        unsafe { msg_send![super(this), init] }
    }
}

thread_local! {
    /// The installed handler (`NSAppleEventManager` does not retain it). Main thread only.
    static HANDLER: RefCell<Option<Retained<QuitEventHandler>>> = const { RefCell::new(None) };
    /// Suspended `quit` events waiting for the outcome. Main thread only.
    static PENDING: RefCell<Vec<NSAppleEventManagerSuspensionID>> = const { RefCell::new(Vec::new()) };
}

/// The event's `keyAEQuitReason`, if it has one.
fn quit_reason(event: &NSAppleEventDescriptor) -> Option<u32> {
    // SAFETY: `attributeDescriptorForKeyword:` takes an `AEKeyword` (FourCharCode, u32) and
    // returns a nullable autoreleased descriptor.
    let reason: Option<Retained<NSAppleEventDescriptor>> =
        unsafe { msg_send![event, attributeDescriptorForKeyword: QUIT_REASON] };
    let reason = reason?;
    // loginwindow sends it as `typeType` or `typeEnumerated`; both coerce (0 when they cannot).
    [reason.enumCodeValue(), reason.typeCodeValue()]
        .into_iter()
        .find(|&code| code != 0)
}

/// Routes the macOS `quit` Apple Event into the quit flow. Call on the main thread, once the
/// shell's state is managed.
pub fn install(app: &AppHandle) {
    let Some(mtm) = MainThreadMarker::new() else {
        tracing::error!("the quit event handler must be installed on the main thread");
        return;
    };
    let handler = QuitEventHandler::new(mtm, app.clone());
    let manager = NSAppleEventManager::sharedAppleEventManager();
    // SAFETY: `handler` implements `handleQuitEvent:withReplyEvent:` with the signature the
    // manager calls (two `NSAppleEventDescriptor`s, no result) and is kept alive in `HANDLER`
    // for the life of the process; the event class and id are `AEEventClass` / `AEEventID`
    // (FourCharCode, u32).
    unsafe {
        let () = msg_send![
            &manager,
            setEventHandler: &*handler,
            andSelector: sel!(handleQuitEvent:withReplyEvent:),
            forEventClass: CORE_EVENT_CLASS,
            andEventID: QUIT_APPLICATION
        ];
    }
    HANDLER.with(|h| *h.borrow_mut() = Some(handler));
    tracing::debug!("system quit requests go through the quit flow");
}

/// Answers every suspended `quit` event: `userCanceledErr` when `cancelled`, else success
/// (the app is exiting). Main thread only (`RunEvent::Exit`, or through `run_on_main_thread`),
/// never from inside the handler.
pub fn answer_pending(cancelled: bool) {
    let ids = PENDING.with(|p| std::mem::take(&mut *p.borrow_mut()));
    if ids.is_empty() {
        return;
    }
    let manager = NSAppleEventManager::sharedAppleEventManager();
    for id in ids {
        if cancelled {
            // SAFETY: `id` came from `suspendCurrentAppleEvent` and was not resumed yet.
            let reply = unsafe { manager.replyAppleEventForSuspensionID(id) };
            // SAFETY: `descriptorType` returns the descriptor's `DescType` (u32).
            let kind: u32 = unsafe { msg_send![&reply, descriptorType] };
            if kind != TYPE_NULL {
                let err = NSAppleEventDescriptor::descriptorWithInt32(USER_CANCELED);
                // SAFETY: the reply is an Apple Event (not typeNull); the keyword is an
                // `AEKeyword` (u32).
                unsafe {
                    let () = msg_send![&reply, setParamDescriptor: &*err, forKeyword: ERROR_NUMBER];
                }
            }
        }
        // SAFETY: as above; each id is resumed exactly once (taken out of `PENDING`).
        unsafe { manager.resumeWithSuspensionID(id) };
    }
}
