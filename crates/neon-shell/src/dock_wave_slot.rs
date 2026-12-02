//! Zero-layout-thrash GPU-transform slot widget for NEON DE Dock icons.
//!
//! Applies continuous wave magnification (`scale`), vertical/edge `lift`, and lateral neighbor
//! `parting` strictly inside GTK4's `WidgetImpl::snapshot` using `gsk::Transform`, without ever
//! mutating CSS classes, margins, or widget allocation sizes. This eliminates per-frame GTK
//! re-layouts and Wayland `zwlr_layer_surface_v1` / Vulkan swapchain recreations while scrubbing
//! the pointer across the Dock.

use std::cell::{Cell, RefCell};

use gtk4::{
    Align, Box as GtkBox, Orientation, Snapshot, Widget, glib, graphene, gsk, prelude::*,
    subclass::prelude::*,
};

mod imp {
    use super::*;

    #[derive(Default)]
    pub struct DockWaveSlot {
        pub(super) icon_slot: RefCell<Option<GtkBox>>,
        pub(super) dot: RefCell<Option<GtkBox>>,
        pub(super) tx: Cell<f32>,
        pub(super) ty: Cell<f32>,
        pub(super) dot_tx: Cell<f32>,
        pub(super) dot_ty: Cell<f32>,
        pub(super) scale: Cell<f32>,
        pub(super) wave_disabled: Cell<bool>,
    }

    #[glib::object_subclass]
    impl ObjectSubclass for DockWaveSlot {
        const NAME: &'static str = "NeonDockWaveSlot";
        type Type = super::DockWaveSlot;
        type ParentType = Widget;
    }

    impl ObjectImpl for DockWaveSlot {
        fn constructed(&self) {
            self.parent_constructed();
            self.scale.set(1.0);
        }

        fn dispose(&self) {
            if let Some(slot) = self.icon_slot.borrow_mut().take() {
                slot.unparent();
            }
            if let Some(dot) = self.dot.borrow_mut().take() {
                dot.unparent();
            }
        }
    }

    impl WidgetImpl for DockWaveSlot {
        fn measure(&self, orientation: Orientation, for_size: i32) -> (i32, i32, i32, i32) {
            if let Some(slot) = self.icon_slot.borrow().as_ref() {
                slot.measure(orientation, for_size)
            } else {
                (0, 0, -1, -1)
            }
        }

        fn size_allocate(&self, width: i32, height: i32, baseline: i32) {
            if let Some(slot) = self.icon_slot.borrow().as_ref() {
                slot.size_allocate(&gtk4::Allocation::new(0, 0, width, height), baseline);
            }
            if let Some(dot) = self.dot.borrow().as_ref()
                && dot.should_layout()
            {
                let (min_w, nat_w, _, _) = dot.measure(Orientation::Horizontal, -1);
                let (min_h, nat_h, _, _) = dot.measure(Orientation::Vertical, -1);
                let dw = nat_w.max(min_w).min(width.max(0));
                let dh = nat_h.max(min_h).min(height.max(0));
                let dx = ((width - dw) / 2).max(0);
                let dy = (height - dh).max(0);
                dot.size_allocate(&gtk4::Allocation::new(dx, dy, dw, dh), -1);
            }
        }

        fn snapshot(&self, snapshot: &Snapshot) {
            let obj = self.obj();
            let tx = self.tx.get();
            let ty = self.ty.get();
            let dot_tx = self.dot_tx.get();
            let dot_ty = self.dot_ty.get();
            let scale = self.scale.get();

            if let Some(slot) = self.icon_slot.borrow().as_ref() {
                let is_transformed =
                    (scale - 1.0).abs() > 0.0005 || tx.abs() > 0.02 || ty.abs() > 0.02;
                if is_transformed {
                    let cx = obj.width() as f32 * 0.5;
                    let cy = obj.height() as f32 * 0.5;
                    let transform = gsk::Transform::new()
                        .translate(&graphene::Point::new(cx + tx, cy + ty))
                        .scale(scale, scale)
                        .translate(&graphene::Point::new(-cx, -cy));
                    snapshot.save();
                    snapshot.transform(Some(&transform));
                    obj.snapshot_child(slot, snapshot);
                    snapshot.restore();
                } else {
                    obj.snapshot_child(slot, snapshot);
                }
            }

            if let Some(dot) = self.dot.borrow().as_ref() {
                if dot_tx.abs() > 0.02 || dot_ty.abs() > 0.02 {
                    snapshot.save();
                    snapshot.translate(&graphene::Point::new(dot_tx, dot_ty));
                    obj.snapshot_child(dot, snapshot);
                    snapshot.restore();
                } else {
                    obj.snapshot_child(dot, snapshot);
                }
            }
        }
    }
}

glib::wrapper! {
    pub struct DockWaveSlot(ObjectSubclass<imp::DockWaveSlot>)
        @extends Widget,
        @implements gtk4::Accessible, gtk4::Buildable, gtk4::ConstraintTarget;
}

impl DockWaveSlot {
    pub fn new(icon_slot: &GtkBox, dot: &GtkBox) -> Self {
        let obj: Self = glib::Object::new();
        obj.set_overflow(gtk4::Overflow::Visible);
        obj.set_halign(Align::Center);
        obj.set_valign(Align::Center);

        icon_slot.set_parent(&obj);
        dot.set_parent(&obj);

        let imp = obj.imp();
        *imp.icon_slot.borrow_mut() = Some(icon_slot.clone());
        *imp.dot.borrow_mut() = Some(dot.clone());
        obj
    }

    pub fn icon_slot(&self) -> Option<GtkBox> {
        self.imp().icon_slot.borrow().clone()
    }

    pub fn dot(&self) -> Option<GtkBox> {
        self.imp().dot.borrow().clone()
    }

    /// Enables or disables GPU wave magnification on this slot (used to disable macOS wave
    /// magnification cleanly when Android Material 3 Expressive dock style is active).
    pub fn set_wave_disabled(&self, disabled: bool) {
        let imp = self.imp();
        if imp.wave_disabled.replace(disabled) != disabled && disabled {
            self.reset_wave_transform();
        }
    }

    pub fn is_wave_disabled(&self) -> bool {
        self.imp().wave_disabled.get()
    }

    /// Updates the pure GPU snapshot transform and queues a repaint (never a resize) only when
    /// values meaningfully change. Returns `true` if a visual change was queued.
    pub fn set_wave_transform(
        &self,
        tx: f32,
        ty: f32,
        dot_tx: f32,
        dot_ty: f32,
        scale: f32,
    ) -> bool {
        let imp = self.imp();
        let (tx, ty, dot_tx, dot_ty, scale) = if imp.wave_disabled.get() {
            (0.0, 0.0, 0.0, 0.0, 1.0)
        } else {
            (tx, ty, dot_tx, dot_ty, scale)
        };
        let changed = (imp.tx.get() - tx).abs() > 0.015
            || (imp.ty.get() - ty).abs() > 0.015
            || (imp.dot_tx.get() - dot_tx).abs() > 0.015
            || (imp.dot_ty.get() - dot_ty).abs() > 0.015
            || (imp.scale.get() - scale).abs() > 0.0004;
        if !changed {
            return false;
        }
        imp.tx.set(tx);
        imp.ty.set(ty);
        imp.dot_tx.set(dot_tx);
        imp.dot_ty.set(dot_ty);
        imp.scale.set(scale);
        self.queue_draw();
        true
    }

    pub fn reset_wave_transform(&self) -> bool {
        self.set_wave_transform(0.0, 0.0, 0.0, 0.0, 1.0)
    }
}
