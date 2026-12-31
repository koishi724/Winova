//! What can drive a strip's `TransformMatrix` on WinRT Composition?
//!
//! `flight.rs` moves each strip with two scalar expressions — `Offset` and
//! `Scale` — because a rectangle cannot become a trapezoid. WacOS draws real
//! trapezoids: it hands DirectComposition a 4x4 perspective matrix and animates
//! seven of its elements with `IDCompositionAnimation`. Our stack is WinRT,
//! where `Visual.TransformMatrix` exists (it is a `Matrix4x4`) but there is no
//! `Matrix4x4KeyFrameAnimation` among the nine keyframe types, so the obvious
//! port has no animation type to hand that property.
//!
//! This probe answers the question without opening a window and without a
//! clock. For each animation type it sets a known baseline matrix, attaches the
//! animation through an `AnimationController`, advances the controller by hand
//! to its midpoint, and reads the property back.
//!
//! Read the verdicts with one caveat in mind: a getter may return the local
//! copy rather than the compositor's value, so `IGNORED` is a strong signal and
//! `DRIVEN` is a conclusive one — but a `DRIVEN` that reads the baseline back is
//! not proof of failure. Anything interesting has to be confirmed on screen.
//!
//! Run: `cargo run -p spikes --bin spike_strip`

use std::time::Instant;

use windows::{
    Foundation::TimeSpan,
    UI::Composition::{AnimationControllerProgressBehavior, CompositionAnimation, Compositor},
    Win32::System::{
        Com::{COINIT_APARTMENTTHREADED, CoInitializeEx},
        WinRT::{
            CreateDispatcherQueueController, DQTAT_COM_STA, DQTYPE_THREAD_CURRENT,
            DispatcherQueueOptions,
        },
    },
    core::{Error, Interface, Result, h},
};
use windows_numerics::{Matrix4x4, Vector2, Vector4};

/// A diagonal matrix. `Default` is all zeroes, which is not the identity.
fn diag(m11: f32, m22: f32, m33: f32, m44: f32) -> Matrix4x4 {
    Matrix4x4 { M11: m11, M22: m22, M33: m33, M44: m44, ..Default::default() }
}

fn differs(a: &Matrix4x4, b: &Matrix4x4) -> bool {
    const EPSILON: f32 = 1e-3;
    [
        a.M11 - b.M11,
        a.M12 - b.M12,
        a.M13 - b.M13,
        a.M14 - b.M14,
        a.M21 - b.M21,
        a.M22 - b.M22,
        a.M23 - b.M23,
        a.M24 - b.M24,
        a.M41 - b.M41,
        a.M42 - b.M42,
        a.M43 - b.M43,
        a.M44 - b.M44,
    ]
    .iter()
    .any(|d| d.abs() > EPSILON)
}

fn describe(error: &Error) -> String {
    format!("0x{:08X} {}", error.code().0 as u32, error.message())
}

fn row(label: &str, verdict: &str, detail: &str) {
    println!("{label:<40} {verdict:<9} {detail}");
}

/// Attaches one animation to `TransformMatrix` and reports what the property
/// holds once the controller has been stepped to the middle of the timeline.
fn probe<F>(compositor: &Compositor, label: &str, build: F)
where
    F: Fn(&Compositor) -> Result<CompositionAnimation>,
{
    let visual = match compositor.CreateSpriteVisual() {
        Ok(v) => v,
        Err(e) => return row(label, "NO VISUAL", &describe(&e)),
    };
    // A baseline the animation should visibly move away from.
    let baseline = diag(1.0, 1.0, 1.0, 1.0);
    if let Err(e) = visual.SetTransformMatrix(baseline) {
        return row(label, "NO BASELINE", &describe(&e));
    }
    let animation = match build(compositor) {
        Ok(a) => a,
        Err(e) => return row(label, "REFUSED", &describe(&e)),
    };
    let controller = match compositor.CreateAnimationController() {
        Ok(c) => c,
        Err(e) => return row(label, "NO CONTROLLER", &describe(&e)),
    };
    if let Err(e) = controller.SetProgressBehavior(AnimationControllerProgressBehavior::Default) {
        return row(label, "NO PROGRESS", &describe(&e));
    }
    if let Err(e) = visual.StartAnimationWithController(h!("TransformMatrix"), &animation, &controller)
    {
        return row(label, "REFUSED", &describe(&e));
    }
    if let Err(e) = controller.SetProgress(0.5) {
        return row(label, "STEP FAILED", &describe(&e));
    }
    match visual.TransformMatrix() {
        Ok(m) if differs(&m, &baseline) => row(
            label,
            "DRIVEN",
            &format!("M11={:.3} M22={:.3} M14={:.4} M41={:.3}", m.M11, m.M22, m.M14, m.M41),
        ),
        Ok(_) => row(label, "IGNORED", "still the baseline"),
        Err(e) => row(label, "READ FAILED", &describe(&e)),
    }
}

fn main() {
    // SAFETY: one initialisation on the thread that owns every compositor
    // object below; the apartment lives as long as the process.
    let com = unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED) };
    println!("CoInitializeEx: 0x{:08X}", com.0 as u32);
    // Composition refuses to build on a thread without a queue: it steps the
    // animations it hands out through that queue's dispatcher.
    let queue = unsafe {
        CreateDispatcherQueueController(DispatcherQueueOptions {
            dwSize: std::mem::size_of::<DispatcherQueueOptions>() as u32,
            threadType: DQTYPE_THREAD_CURRENT,
            apartmentType: DQTAT_COM_STA,
        })
    };
    let _queue = match queue {
        Ok(q) => q,
        Err(e) => return println!("no dispatcher queue: {}", describe(&e)),
    };
    println!("TransformMatrix on WinRT Composition — what can drive it\n");
    let compositor = match Compositor::new() {
        Ok(c) => c,
        Err(e) => return println!("no compositor: {}", describe(&e)),
    };
    println!("{:<40} {:<9} {}", "case", "verdict", "property after step 50%");
    println!("{}", "-".repeat(88));

    // The obvious port from WacOS: one animation per matrix element. WinRT has
    // no matrix keyframe, so a scalar is the closest thing — and the wrong type.
    probe(&compositor, "scalar keyframe  1 -> 3", |c| {
        let a = c.CreateScalarKeyFrameAnimation()?;
        a.SetDuration(TimeSpan { Duration: 4_000_000 })?;
        a.InsertKeyFrame(0.0, 1.0)?;
        a.InsertKeyFrame(1.0, 3.0)?;
        a.cast()
    });

    probe(&compositor, "vector4 keyframe  1 -> 2", |c| {
        let a = c.CreateVector4KeyFrameAnimation()?;
        a.SetDuration(TimeSpan { Duration: 4_000_000 })?;
        a.InsertKeyFrame(0.0, Vector4 { X: 1.0, Y: 1.0, Z: 1.0, W: 1.0 })?;
        a.InsertKeyFrame(1.0, Vector4 { X: 2.0, Y: 2.0, Z: 1.0, W: 1.0 })?;
        a.cast()
    });

    // The interesting one: an expression that evaluates to a matrix, handed to
    // a property that is a matrix. `SetMatrix4x4Parameter` exists, so the
    // question is only whether the result may be a Matrix4x4.
    probe(&compositor, "expression \"m\" (matrix parameter)", |c| {
        let a = c.CreateExpressionAnimation()?;
        a.SetExpression(h!("m"))?;
        a.SetMatrix4x4Parameter(h!("m"), diag(2.0, 2.0, 1.0, 1.0))?;
        a.cast()
    });

    probe(&compositor, "expression \"Matrix4x4(2,0,0,...)\"", |c| {
        let a = c.CreateExpressionAnimation()?;
        a.SetExpression(h!("Matrix4x4(2,0,0,0, 0,2,0,0, 0,0,1,0, 0,0,0,1)"))?;
        a.cast()
    });

    probe(&compositor, "expression \"m * 2\" (matrix * scalar)", |c| {
        let a = c.CreateExpressionAnimation()?;
        a.SetExpression(h!("m * 2"))?;
        a.SetMatrix4x4Parameter(h!("m"), diag(1.5, 1.5, 1.0, 1.0))?;
        a.cast()
    });

    probe(&compositor, "expression \"m.M11\" (control, scalar)", |c| {
        let a = c.CreateExpressionAnimation()?;
        a.SetExpression(h!("m.M11"))?;
        a.SetMatrix4x4Parameter(h!("m"), diag(2.0, 2.0, 1.0, 1.0))?;
        a.cast()
    });

    calibrate(&compositor);

    // The fallback if nothing above animates: write the matrix from the UI
    // thread every frame. This is the floor cost of that path.
    match compositor.CreateSpriteVisual() {
        Ok(v) => {
            let started = Instant::now();
            let mut failures = 0;
            for i in 0..1000 {
                let s = 1.0 + (i as f32) * 1e-4;
                if v.SetTransformMatrix(diag(s, s, 1.0, 1.0)).is_err() {
                    failures += 1;
                }
            }
            let per_call = started.elapsed().as_secs_f64() * 1000.0 / 1000.0;
            println!(
                "\nSetTransformMatrix: {per_call:.4} ms/call ({failures} failures) — \
                 110 strips per frame ≈ {:.2} ms",
                per_call * 110.0
            );
        }
        Err(e) => println!("\nSetTransformMatrix timing skipped: {}", describe(&e)),
    }
}

/// Calibrates the probe itself. `Size` is a `Vector2` the compositor is known to
/// animate; if the read-back shows the interpolated value, then an `IGNORED`
/// above means the matrix really did not move. If it shows the baseline, the
/// getter is a local copy and none of the verdicts above mean anything — the
/// only way left is to render and look.
fn calibrate(compositor: &Compositor) {
    let visual = match compositor.CreateSpriteVisual() {
        Ok(v) => v,
        Err(e) => return println!("
calibration skipped: {}", describe(&e)),
    };
    let baseline = Vector2 { X: 10.0, Y: 10.0 };
    if let Err(e) = visual.SetSize(baseline) {
        return println!("
calibration skipped: {}", describe(&e));
    }
    let build = || -> Result<()> {
        let a = compositor.CreateVector2KeyFrameAnimation()?;
        a.SetDuration(TimeSpan { Duration: 4_000_000 })?;
        a.InsertKeyFrame(0.0, baseline)?;
        a.InsertKeyFrame(1.0, Vector2 { X: 210.0, Y: 210.0 })?;
        let controller = compositor.CreateAnimationController()?;
        controller.SetProgressBehavior(AnimationControllerProgressBehavior::Default)?;
        visual.StartAnimationWithController(h!("Size"), &a, &controller)?;
        controller.SetProgress(0.5)?;
        Ok(())
    };
    if let Err(e) = build() {
        return println!("
calibration refused: {}", describe(&e));
    }
    match visual.Size() {
        Ok(s) => println!(
            "
calibration: Size read back as {:.1} (baseline 10, keyframe midpoint 110) -> {}",
            s.X,
            if (s.X - 110.0).abs() < 1.0 {
                "the getter reflects the compositor, so IGNORED is real"
            } else {
                "the getter is a local copy, IGNORED proves nothing"
            }
        ),
        Err(e) => println!("
calibration read failed: {}", describe(&e)),
    }
}
