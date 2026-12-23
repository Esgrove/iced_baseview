//! Checks that input is handled in the order and at the position it arrived in,
//! even when several native events arrive before the next draw.
//!
//! The editor window is a child of a hidden window, and its input is sent directly to it,
//! so the tests need neither the real pointer nor the keyboard focus.
#![cfg(windows)]

use std::num::NonZeroIsize;
use std::ptr::{null, null_mut};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};

use iced_baseview::baseview::dpi::PhysicalSize;
use iced_baseview::keyboard::{self, Key, key::Named};
use iced_baseview::widget::{column, container, mouse_area, operation, row, space, text_input};
use iced_baseview::{
    Element, Event, Fill, IcedWindowSettings, PollSubNotifier, Program, Renderer, Settings,
    Subscription, Task, Theme, event, executor, window,
};
use raw_window_handle::{
    HandleError, HasWindowHandle, RawWindowHandle, Win32WindowHandle, WindowHandle,
};
use windows_sys::Win32::Foundation::HWND;
use windows_sys::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DestroyWindow, DispatchMessageW, GW_CHILD, GetWindow, MSG, PM_REMOVE,
    PeekMessageW, SendMessageW, TranslateMessage, WM_KEYDOWN, WM_KEYUP, WM_LBUTTONDOWN,
    WM_LBUTTONUP, WM_MOUSEMOVE, WS_EX_NOACTIVATE, WS_POPUP,
};

const SIZE: i32 = 400;
/// `VK_F1`, which has no character message and which no widget captures.
const FOCUS_KEY: usize = 0x70;
/// Covers many draw timer periods and the subscription threads.
const SETTLE_TIME: Duration = Duration::from_millis(300);
const TIMEOUT: Duration = Duration::from_secs(10);

/// Held by the one test that runs an editor,
/// because software Direct3D 12 devices crash when several threads use their own.
static EXCLUSIVE: Mutex<()> = Mutex::new(());

/// Hidden top level window that owns the editor window under test.
struct Parent(HWND);

impl Parent {
    fn new() -> Self {
        let class: Vec<u16> = "STATIC\0".encode_utf16().collect();
        // SAFETY: the class name is a valid terminated string, and `STATIC` is a system class.
        let window = unsafe {
            CreateWindowExW(
                WS_EX_NOACTIVATE,
                class.as_ptr(),
                null(),
                WS_POPUP,
                0,
                0,
                SIZE,
                SIZE,
                null_mut(),
                null_mut(),
                null_mut(),
                null(),
            )
        };
        assert!(!window.is_null(), "parent window");
        Self(window)
    }

    fn child(&self) -> HWND {
        // SAFETY: the parent window is alive until this is dropped.
        let child = unsafe { GetWindow(self.0, GW_CHILD) };
        assert!(!child.is_null(), "editor window");
        child
    }
}

impl Drop for Parent {
    fn drop(&mut self) {
        // SAFETY: this thread created the window.
        unsafe { DestroyWindow(self.0) };
    }
}

impl HasWindowHandle for Parent {
    fn window_handle(&self) -> Result<WindowHandle<'_>, HandleError> {
        let handle = Win32WindowHandle::new(NonZeroIsize::new(self.0 as isize).unwrap());
        // SAFETY: the window lives as long as the borrow of its owner.
        Ok(unsafe { WindowHandle::borrow_raw(RawWindowHandle::Win32(handle)) })
    }
}

/// What the program under test observed.
#[derive(Clone, Default)]
struct Observed {
    presses: Arc<AtomicUsize>,
    views: Arc<AtomicUsize>,
    first_focused: Arc<Mutex<Option<bool>>>,
}

#[derive(Debug, Clone)]
enum Message {
    Pressed,
    Edited,
    FocusSecond,
    QueryFocus,
    FirstFocused(bool),
}

/// The program itself holds the observations, so it needs no other state.
struct Editor {
    observed: Observed,
    view: fn() -> Element<'static, Message>,
}

impl Program for Editor {
    type State = ();
    type Message = Message;
    type Theme = Theme;
    type Renderer = Renderer;
    type Executor = executor::Default;

    fn name() -> &'static str {
        "input order"
    }

    fn settings(&self) -> Settings {
        Settings::default()
    }

    fn window(&self) -> Option<window::Settings> {
        None
    }

    fn boot(&self) -> ((), Task<Message>) {
        ((), Task::none())
    }

    fn update(&self, _: &mut (), message: Message) -> Task<Message> {
        match message {
            Message::Pressed => {
                self.observed.presses.fetch_add(1, Ordering::Relaxed);
            }
            Message::Edited => {}
            Message::FocusSecond => return operation::focus("second"),
            Message::QueryFocus => {
                return operation::is_focused("first").map(Message::FirstFocused);
            }
            Message::FirstFocused(focused) => {
                *self.observed.first_focused.lock().unwrap() = Some(focused);
            }
        }
        Task::none()
    }

    fn view<'a>(&self, _: &'a (), _: window::Id) -> Element<'a, Message> {
        self.observed.views.fetch_add(1, Ordering::Relaxed);
        (self.view)()
    }

    fn subscription(&self, _: &()) -> Subscription<Message> {
        event::listen_with(|event, _, _| match event {
            Event::Keyboard(keyboard::Event::KeyPressed {
                key: Key::Named(Named::F1),
                ..
            }) => Some(Message::FocusSecond),
            _ => None,
        })
    }
}

/// Runs one editor and gives the test its window, its message sender, and its observations.
fn with_editor(
    view: fn() -> Element<'static, Message>,
    test: impl FnOnce(HWND, &mut dyn FnMut(Message), &Observed),
) {
    let _exclusive = EXCLUSIVE.lock().unwrap_or_else(PoisonError::into_inner);
    let parent = Parent::new();
    let observed = Observed::default();
    let program_observed = observed.clone();
    let (window, mut sender) = iced_baseview::create_window(
        IcedWindowSettings::new()
            .with_size(PhysicalSize::new(SIZE as u32, SIZE as u32))
            .with_parent(&parent),
        PollSubNotifier::new(),
        move |_| {
            Ok(Editor {
                observed: program_observed,
                view,
            })
        },
        None,
    )
    .unwrap();
    pump(SETTLE_TIME);
    test(
        parent.child(),
        &mut |message| sender.send_message(message).unwrap(),
        &observed,
    );
    window.close();
    pump(Duration::from_millis(50));
}

/// Dispatches this thread's native messages, which includes the draw timer.
fn pump(duration: Duration) {
    let end = Instant::now() + duration;
    while Instant::now() < end {
        // SAFETY: `MSG` is plain data, and only this thread's queue is read.
        unsafe {
            let mut message: MSG = std::mem::zeroed();
            while PeekMessageW(&mut message, null_mut(), 0, 0, PM_REMOVE) != 0 {
                TranslateMessage(&message);
                DispatchMessageW(&message);
            }
        }
        std::thread::sleep(Duration::from_millis(1));
    }
}

/// Delivers one message synchronously, so no draw can run between consecutive calls.
fn send(window: HWND, message: u32, wparam: usize, x: i32, y: i32) {
    // SAFETY: the window belongs to this thread and the messages carry no pointers.
    unsafe { SendMessageW(window, message, wparam, ((y << 16) | x) as isize) };
}

fn click(window: HWND, x: i32, y: i32) {
    send(window, WM_MOUSEMOVE, 0, x, y);
    send(window, WM_LBUTTONDOWN, 1, x, y);
    send(window, WM_LBUTTONUP, 0, x, y);
}

fn first_is_focused(sender: &mut dyn FnMut(Message), observed: &Observed) -> bool {
    sender(Message::QueryFocus);
    let deadline = Instant::now() + TIMEOUT;
    loop {
        pump(Duration::from_millis(20));
        if let Some(focused) = *observed.first_focused.lock().unwrap() {
            return focused;
        }
        assert!(Instant::now() < deadline, "the editor did not answer");
    }
}

/// Fills the left half with an area that reports presses.
fn grip_view() -> Element<'static, Message> {
    row![
        mouse_area(container(space()).width(Fill).height(Fill)).on_press(Message::Pressed),
        space().width(Fill).height(Fill),
    ]
    .into()
}

fn fields_view() -> Element<'static, Message> {
    column![
        text_input("", "").id("first").on_input(|_| Message::Edited),
        text_input("", "")
            .id("second")
            .on_input(|_| Message::Edited),
    ]
    .into()
}

#[test]
fn press_is_handled_where_it_happened_when_the_pointer_moves_before_the_draw() {
    with_editor(grip_view, |window, _, observed| {
        send(window, WM_MOUSEMOVE, 0, 20, 20);
        send(window, WM_LBUTTONDOWN, 1, 20, 20);
        send(window, WM_MOUSEMOVE, 1, SIZE - 20, SIZE - 20);
        send(window, WM_LBUTTONUP, 0, SIZE - 20, SIZE - 20);
        pump(SETTLE_TIME);
        assert_eq!(
            observed.presses.load(Ordering::Relaxed),
            1,
            "press in the area"
        );

        send(window, WM_MOUSEMOVE, 0, SIZE - 20, SIZE - 20);
        send(window, WM_LBUTTONDOWN, 1, SIZE - 20, SIZE - 20);
        send(window, WM_MOUSEMOVE, 1, 20, 20);
        send(window, WM_LBUTTONUP, 0, 20, 20);
        pump(SETTLE_TIME);
        assert_eq!(
            observed.presses.load(Ordering::Relaxed),
            1,
            "press outside the area"
        );
    });
}

#[test]
fn pointer_moves_without_buttons_do_not_rebuild_the_view() {
    with_editor(grip_view, |window, _, observed| {
        let before = observed.views.load(Ordering::Relaxed);
        for step in 0..100 {
            send(window, WM_MOUSEMOVE, 0, 20 + step, 20);
        }
        assert_eq!(observed.views.load(Ordering::Relaxed), before);
    });
}

#[test]
fn message_sent_before_a_click_is_applied_before_it() {
    with_editor(fields_view, |window, sender, observed| {
        sender(Message::FocusSecond);
        click(window, 20, 10);
        assert!(first_is_focused(sender, observed));
    });
}

#[test]
fn subscription_message_of_a_key_is_applied_before_a_later_click() {
    with_editor(fields_view, |window, sender, observed| {
        send(window, WM_KEYDOWN, FOCUS_KEY, 1, 0);
        send(window, WM_KEYUP, FOCUS_KEY, 1, 0);
        // Subscriptions run on other threads. No draw runs here, because nothing is pumped.
        std::thread::sleep(SETTLE_TIME);
        click(window, 20, 10);
        assert!(first_is_focused(sender, observed));
    });
}
