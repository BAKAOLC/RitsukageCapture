//! Wait for either the next sample or a control message. A per-job waitable
//! timer avoids changing timer resolution for the desktop or spinning a core.
use std::{
    os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle},
    ptr::{null, null_mut},
    time::Duration,
};
use windows_sys::Win32::{
    Foundation::WAIT_FAILED,
    System::Threading::{
        CreateEventW, CreateWaitableTimerExW, SetEvent, SetWaitableTimer, WaitForMultipleObjects,
        CREATE_WAITABLE_TIMER_HIGH_RESOLUTION, INFINITE, TIMER_ALL_ACCESS,
    },
};

pub(super) struct FrameTimer {
    timer: OwnedHandle,
    event: OwnedHandle,
}

impl FrameTimer {
    pub fn new() -> Option<Self> {
        unsafe {
            let timer = CreateWaitableTimerExW(
                null(),
                null(),
                CREATE_WAITABLE_TIMER_HIGH_RESOLUTION,
                TIMER_ALL_ACCESS,
            );
            if timer.is_null() {
                // Older Windows builds still support the channel-based wait.
                return None;
            }
            let timer = OwnedHandle::from_raw_handle(timer);
            let event = CreateEventW(null(), 0, 0, null());
            if event.is_null() {
                return None;
            }
            Some(Self {
                timer,
                event: OwnedHandle::from_raw_handle(event),
            })
        }
    }

    pub fn wake(&self) {
        unsafe {
            SetEvent(self.event.as_raw_handle());
        }
    }

    pub fn wait(&self, remaining: Duration) -> bool {
        // Negative values are relative due times in 100 ns units.
        let due = -(remaining.as_nanos().div_ceil(100) as i64);
        let handles = [self.event.as_raw_handle(), self.timer.as_raw_handle()];
        unsafe {
            SetWaitableTimer(handles[1], &due, 0, None, null_mut(), 0) != 0
                && WaitForMultipleObjects(2, handles.as_ptr(), 0, INFINITE) != WAIT_FAILED
        }
    }
}
