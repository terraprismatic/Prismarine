//! Composite a premultiplied CPU image in TH19's existing text pass.
use super::{GameMemory, LocalMemory};
use crate::probe::report;
use serde_json::{Value, json};
use std::{cell::RefCell, collections::HashSet, ffi::c_void, mem::size_of, ptr};
use windows::{Win32::Graphics::Direct3D9::*, core::Interface};

// v1.10c CreateDevice out slot, also read directly by the stock text pass.
const DEVICE_RVA: usize = 0x22bb48;
const MAX_EDGE: u32 = 2048;

struct Cached {
    texture: Option<IDirect3DTexture9>,
    device: IDirect3DDevice9,
    size: [u32; 2],
    revision: u64,
}

thread_local! {
    static CACHE: RefCell<Option<Cached>> = const { RefCell::new(None) };
    static FAILURES: RefCell<HashSet<&'static str>> = RefCell::new(HashSet::new());
}

pub(super) fn clear() {
    let _ = CACHE.try_with(|cache| {
        if let Ok(mut cache) = cache.try_borrow_mut() {
            *cache = None;
        }
    });
}

struct Failure(&'static str, Value);
type Result<T> = std::result::Result<T, Failure>;

fn checked<T>(stage: &'static str, result: windows::core::Result<T>) -> Result<T> {
    result.map_err(|error| Failure(stage, json!({"hresult": error.code().0})))
}

pub(super) fn draw(
    base: usize,
    width: u32,
    height: u32,
    revision: u64,
    paint: impl FnOnce() -> Option<Vec<u32>>,
) -> bool {
    let result = draw_inner(base, width, height, revision, paint);
    if let Err(Failure(stage, detail)) = result {
        if FAILURES.with_borrow_mut(|seen| seen.insert(stage)) {
            report(json!({"event":"hud_surface_failed","stage":stage,
                "width":width,"height":height,"detail":detail}));
        }
        return false;
    }
    true
}

fn draw_inner(
    base: usize,
    width: u32,
    height: u32,
    revision: u64,
    paint: impl FnOnce() -> Option<Vec<u32>>,
) -> Result<()> {
    if !(1..=MAX_EDGE).contains(&width) || !(1..=MAX_EDGE).contains(&height) {
        return Err(Failure("size", Value::Null));
    }
    let mut slot = [0; size_of::<usize>()];
    if !base
        .checked_add(DEVICE_RVA)
        .is_some_and(|addr| LocalMemory.read(addr, &mut slot))
    {
        return Err(Failure("read_device_slot", Value::Null));
    }
    let raw = usize::from_le_bytes(slot) as *mut c_void;
    // SAFETY: Only the verified x86 v1.10c hook may call this, on the render
    // thread after stock drawing. A non-null value is the game's COM pointer.
    let device = unsafe { IDirect3DDevice9::from_raw_borrowed(&raw) }
        .ok_or(Failure("null_device", Value::Null))?;

    let mut viewport = D3DVIEWPORT9::default();
    let mut target = D3DSURFACE_DESC::default();
    // SAFETY: Live device and writable output structures; getters change no state.
    unsafe {
        checked("device_status", device.TestCooperativeLevel())?;
        checked("viewport", device.GetViewport(&mut viewport))?;
        let surface = checked("render_target", device.GetRenderTarget(0))?;
        checked("target_desc", surface.GetDesc(&mut target))?;
    }
    let vp = [viewport.X, viewport.Y, viewport.Width, viewport.Height];
    let rt = [target.Width, target.Height];
    let x = target.Width.saturating_sub(width) / 2;
    let y = target.Height.saturating_sub(height) / 2;
    // Accept the centered inner viewport or a full-target viewport with the
    // same centered inner rectangle. Do not infer scaling or move the viewport.
    if target.Width < width
        || target.Height < height
        || (vp != [x, y, width, height] && vp != [0, 0, target.Width, target.Height])
    {
        return Err(Failure(
            "viewport_mapping",
            json!({"viewport":vp,"target":rt}),
        ));
    }

    // Power-of-two backing works even on D3D9 hardware with NPOT restrictions.
    let tw = width.next_power_of_two();
    let th = height.next_power_of_two();
    let texture = CACHE.with(|cell| {
        let mut cache = cell
            .try_borrow_mut()
            .map_err(|_| Failure("reentrant", Value::Null))?;
        let same_surface = cache
            .as_ref()
            .is_some_and(|entry| entry.device.as_raw() == raw && entry.size == [width, height]);
        if same_surface
            && let Some(entry) = cache.as_ref()
            && entry.revision == revision
        {
            return entry
                .texture
                .clone()
                .ok_or(Failure("cached_upload_failure", Value::Null));
        }
        let previous = cache.take();
        let existing = if same_surface {
            previous.and_then(|entry| entry.texture)
        } else {
            None
        };
        let texture = upload(device, existing, [width, height], [tw, th], paint);
        // A failed update must not display stale pixels or run paint every frame.
        *cache = Some(Cached {
            texture: texture.as_ref().ok().cloned(),
            device: device.clone(),
            size: [width, height],
            revision,
        });
        texture
    })?;

    // D3D9 pretransformed coordinates are in render-target pixels. Point
    // sampling and the half-pixel offset align one source texel per pixel.
    let vertex = |x: u32, y: u32, u: f32, v: f32| [x as f32 - 0.5, y as f32 - 0.5, 0., 1., u, v];
    let u = width as f32 / tw as f32;
    let v = height as f32 / th as f32;
    let quad = [
        vertex(x, y, 0., 0.),
        vertex(x + width, y, u, 0.),
        vertex(x, y + height, 0., v),
        vertex(x + width, y + height, u, v),
    ];
    composite(device, &texture, &quad)?;
    static FIRST: std::sync::Once = std::sync::Once::new();
    FIRST.call_once(|| {
        report(
            json!({"event":"hud_surface_draw","width":width,"height":height,
        "viewport":vp,"target":rt,"origin":[x,y]}),
        )
    });
    Ok(())
}

fn upload(
    device: &IDirect3DDevice9,
    existing: Option<IDirect3DTexture9>,
    [width, height]: [u32; 2],
    [tw, th]: [u32; 2],
    paint: impl FnOnce() -> Option<Vec<u32>>,
) -> Result<IDirect3DTexture9> {
    let pixels = paint().ok_or(Failure("paint", Value::Null))?;
    if pixels.len() != (width * height) as usize {
        return Err(Failure("pixel_count", json!({"actual":pixels.len()})));
    }
    // SAFETY: Managed texture belongs to this device. The lock covers level 0
    // and is always released after a successful LockRect, including bad pitch.
    unsafe {
        let texture = if let Some(texture) = existing {
            texture
        } else {
            let mut texture = None;
            checked(
                "create_texture",
                device.CreateTexture(
                    tw,
                    th,
                    1,
                    0,
                    D3DFMT_A8R8G8B8,
                    D3DPOOL_MANAGED,
                    &mut texture,
                    ptr::null_mut(),
                ),
            )?;
            texture.ok_or(Failure("null_texture", Value::Null))?
        };
        let mut lock = D3DLOCKED_RECT::default();
        checked(
            "lock_texture",
            texture.LockRect(0, &mut lock, ptr::null(), 0),
        )?;
        let valid = !lock.pBits.is_null()
            && lock.Pitch >= (tw * 4) as i32
            && (lock.Pitch as usize)
                .checked_mul(th as usize)
                .is_some_and(|n| n <= isize::MAX as usize);
        if valid {
            let row_bytes = width as usize * 4;
            for row in 0..th as usize {
                let dst = lock.pBits.cast::<u8>().add(row * lock.Pitch as usize);
                if row < height as usize {
                    ptr::copy_nonoverlapping(
                        pixels.as_ptr().add(row * width as usize).cast(),
                        dst,
                        row_bytes,
                    );
                    ptr::write_bytes(dst.add(row_bytes), 0, tw as usize * 4 - row_bytes);
                } else {
                    ptr::write_bytes(dst, 0, tw as usize * 4);
                }
            }
        }
        checked("unlock_texture", texture.UnlockRect(0))?;
        if !valid {
            return Err(Failure("texture_pitch", json!({"pitch":lock.Pitch})));
        }
        Ok(texture)
    }
}

fn composite(
    device: &IDirect3DDevice9,
    texture: &IDirect3DTexture9,
    quad: &[[f32; 6]; 4],
) -> Result<()> {
    // SAFETY: All calls are on the game's render thread inside its scene. Save
    // state before mutation and attempt both restores even when drawing fails.
    unsafe {
        let state = checked("state_block", device.CreateStateBlock(D3DSBT_ALL))?;
        checked("capture", state.Capture())?;
        let (mut stream, mut offset, mut stride) = (None, 0, 0);
        checked(
            "get_stream0",
            device.GetStreamSource(0, &mut stream, &mut offset, &mut stride),
        )?;
        let render = (|| {
            checked(
                "vertex_shader",
                device.SetVertexShader(None::<&IDirect3DVertexShader9>),
            )?;
            checked(
                "pixel_shader",
                device.SetPixelShader(None::<&IDirect3DPixelShader9>),
            )?;
            checked("fvf", device.SetFVF(D3DFVF_XYZRHW | D3DFVF_TEX1))?;
            for (key, value) in [
                (D3DRS_ZENABLE, 0),
                (D3DRS_ZWRITEENABLE, 0),
                (D3DRS_STENCILENABLE, 0),
                (D3DRS_ALPHATESTENABLE, 0),
                (D3DRS_FOGENABLE, 0),
                (D3DRS_SCISSORTESTENABLE, 0),
                (D3DRS_CLIPPLANEENABLE, 0),
                (D3DRS_WRAP0, 0),
                (D3DRS_SRGBWRITEENABLE, 0),
                (D3DRS_CULLMODE, D3DCULL_NONE.0 as u32),
                (D3DRS_FILLMODE, D3DFILL_SOLID.0 as u32),
                (D3DRS_COLORWRITEENABLE, 0x7), // RGB only; preserve the game's destination alpha.
                (D3DRS_ALPHABLENDENABLE, 1),
                (D3DRS_SEPARATEALPHABLENDENABLE, 0),
                (D3DRS_BLENDOP, D3DBLENDOP_ADD.0 as u32),
                (D3DRS_SRCBLEND, D3DBLEND_ONE.0 as u32),
                (D3DRS_DESTBLEND, D3DBLEND_INVSRCALPHA.0 as u32),
            ] {
                checked("render_state", device.SetRenderState(key, value)).map_err(
                    |mut error| {
                        error.1["state"] = json!(key.0);
                        error
                    },
                )?;
            }
            checked("bind_texture", device.SetTexture(0, &**texture))?;
            for (stage, key, value) in [
                (0, D3DTSS_COLOROP, D3DTOP_SELECTARG1.0 as u32),
                (0, D3DTSS_COLORARG1, D3DTA_TEXTURE),
                (0, D3DTSS_ALPHAOP, D3DTOP_SELECTARG1.0 as u32),
                (0, D3DTSS_ALPHAARG1, D3DTA_TEXTURE),
                (0, D3DTSS_RESULTARG, D3DTA_CURRENT),
                (0, D3DTSS_TEXCOORDINDEX, 0),
                (0, D3DTSS_TEXTURETRANSFORMFLAGS, 0),
                (1, D3DTSS_COLOROP, D3DTOP_DISABLE.0 as u32),
            ] {
                checked(
                    "texture_stage",
                    device.SetTextureStageState(stage, key, value),
                )?;
            }
            for (key, value) in [
                (D3DSAMP_ADDRESSU, D3DTADDRESS_CLAMP.0 as u32),
                (D3DSAMP_ADDRESSV, D3DTADDRESS_CLAMP.0 as u32),
                (D3DSAMP_MINFILTER, D3DTEXF_POINT.0 as u32),
                (D3DSAMP_MAGFILTER, D3DTEXF_POINT.0 as u32),
                (D3DSAMP_MIPFILTER, D3DTEXF_NONE.0 as u32),
                (D3DSAMP_SRGBTEXTURE, 0),
            ] {
                checked("sampler_state", device.SetSamplerState(0, key, value))?;
            }
            checked(
                "draw_quad",
                device.DrawPrimitiveUP(
                    D3DPT_TRIANGLESTRIP,
                    2,
                    quad.as_ptr().cast(),
                    size_of::<[f32; 6]>() as u32,
                ),
            )
        })();
        let apply = checked("restore_state", state.Apply());
        // DrawPrimitiveUP clears stream 0. Restore it explicitly after Apply.
        let stream = checked(
            "restore_stream0",
            device.SetStreamSource(0, stream.as_ref(), offset, stride),
        );
        apply.and(stream).and(render)
    }
}
