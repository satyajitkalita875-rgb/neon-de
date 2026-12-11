//! Regression tests for pointer scroll axis conversion (`AxisSource::Finger` / `Wheel`).

use std::path::PathBuf;

use neon_compositor::input::{compute_pointer_axis_actions, PointerAxisAction};
use smithay::backend::input::{
    Axis, AxisRelativeDirection, AxisSource, Device, DeviceCapability, Event, InputBackend,
    PointerAxisEvent, UnusedEvent,
};

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
struct MockDevice;

impl Device for MockDevice {
    fn id(&self) -> String {
        "mock-touchpad".into()
    }
    fn name(&self) -> String {
        "Mock Touchpad".into()
    }
    fn has_capability(&self, capability: DeviceCapability) -> bool {
        capability == DeviceCapability::Pointer
    }
    fn usb_id(&self) -> Option<(u32, u32)> {
        None
    }
    fn syspath(&self) -> Option<PathBuf> {
        None
    }
}

struct MockAxisBackend;

impl InputBackend for MockAxisBackend {
    type Device = MockDevice;
    type KeyboardKeyEvent = UnusedEvent;
    type PointerAxisEvent = MockAxisEvent;
    type PointerButtonEvent = UnusedEvent;
    type PointerMotionEvent = UnusedEvent;
    type PointerMotionAbsoluteEvent = UnusedEvent;
    type GestureSwipeBeginEvent = UnusedEvent;
    type GestureSwipeUpdateEvent = UnusedEvent;
    type GestureSwipeEndEvent = UnusedEvent;
    type GesturePinchBeginEvent = UnusedEvent;
    type GesturePinchUpdateEvent = UnusedEvent;
    type GesturePinchEndEvent = UnusedEvent;
    type GestureHoldBeginEvent = UnusedEvent;
    type GestureHoldEndEvent = UnusedEvent;
    type TouchDownEvent = UnusedEvent;
    type TouchUpEvent = UnusedEvent;
    type TouchMotionEvent = UnusedEvent;
    type TouchCancelEvent = UnusedEvent;
    type TouchFrameEvent = UnusedEvent;
    type TabletToolAxisEvent = UnusedEvent;
    type TabletToolProximityEvent = UnusedEvent;
    type TabletToolTipEvent = UnusedEvent;
    type TabletToolButtonEvent = UnusedEvent;
    type SwitchToggleEvent = UnusedEvent;
    type SpecialEvent = ();
}

#[derive(Clone, Copy)]
struct MockAxisEvent {
    source: AxisSource,
    horiz: Option<f64>,
    vert: Option<f64>,
    horiz_v120: Option<f64>,
    vert_v120: Option<f64>,
    horiz_dir: AxisRelativeDirection,
    vert_dir: AxisRelativeDirection,
}

impl Default for MockAxisEvent {
    fn default() -> Self {
        Self {
            source: AxisSource::Finger,
            horiz: None,
            vert: None,
            horiz_v120: None,
            vert_v120: None,
            horiz_dir: AxisRelativeDirection::Identical,
            vert_dir: AxisRelativeDirection::Identical,
        }
    }
}

impl Event<MockAxisBackend> for MockAxisEvent {
    fn time(&self) -> u64 {
        1_000_000
    }

    fn device(&self) -> MockDevice {
        MockDevice
    }
}

impl PointerAxisEvent<MockAxisBackend> for MockAxisEvent {
    fn amount(&self, axis: Axis) -> Option<f64> {
        match axis {
            Axis::Horizontal => self.horiz,
            Axis::Vertical => self.vert,
        }
    }

    fn amount_v120(&self, axis: Axis) -> Option<f64> {
        match axis {
            Axis::Horizontal => self.horiz_v120,
            Axis::Vertical => self.vert_v120,
        }
    }

    fn source(&self) -> AxisSource {
        self.source
    }

    fn relative_direction(&self, axis: Axis) -> AxisRelativeDirection {
        match axis {
            Axis::Horizontal => self.horiz_dir,
            Axis::Vertical => self.vert_dir,
        }
    }
}

#[test]
fn vertical_touchpad_scroll_does_not_emit_horizontal_stop() {
    let ev = MockAxisEvent {
        source: AxisSource::Finger,
        horiz: None,
        vert: Some(12.5),
        vert_dir: AxisRelativeDirection::Inverted,
        ..Default::default()
    };

    let (horiz, vert) = compute_pointer_axis_actions::<MockAxisBackend>(&ev);
    assert_eq!(horiz, None);
    assert_eq!(
        vert,
        Some(PointerAxisAction {
            value: Some(12.5),
            v120: None,
            stop: false,
            relative_direction: AxisRelativeDirection::Inverted,
        })
    );
}

#[test]
fn horizontal_touchpad_scroll_does_not_emit_vertical_stop() {
    let ev = MockAxisEvent {
        source: AxisSource::Finger,
        horiz: Some(-7.25),
        vert: None,
        ..Default::default()
    };

    let (horiz, vert) = compute_pointer_axis_actions::<MockAxisBackend>(&ev);
    assert_eq!(
        horiz,
        Some(PointerAxisAction {
            value: Some(-7.25),
            v120: None,
            stop: false,
            relative_direction: AxisRelativeDirection::Identical,
        })
    );
    assert_eq!(vert, None);
}

#[test]
fn explicit_zero_finger_lift_emits_stop_only_on_ended_axis() {
    let ev = MockAxisEvent {
        source: AxisSource::Finger,
        horiz: None,
        vert: Some(0.0),
        ..Default::default()
    };

    let (horiz, vert) = compute_pointer_axis_actions::<MockAxisBackend>(&ev);
    assert_eq!(horiz, None);
    assert_eq!(
        vert,
        Some(PointerAxisAction {
            value: None,
            v120: None,
            stop: true,
            relative_direction: AxisRelativeDirection::Identical,
        })
    );
}

#[test]
fn wheel_scroll_scales_v120_without_stopping_absent_axis() {
    let ev = MockAxisEvent {
        source: AxisSource::Wheel,
        horiz: None,
        vert: None,
        horiz_v120: None,
        vert_v120: Some(120.0),
        ..Default::default()
    };

    let (horiz, vert) = compute_pointer_axis_actions::<MockAxisBackend>(&ev);
    assert_eq!(horiz, None);
    assert_eq!(
        vert,
        Some(PointerAxisAction {
            value: Some(15.0),
            v120: Some(120),
            stop: false,
            relative_direction: AxisRelativeDirection::Identical,
        })
    );
}
