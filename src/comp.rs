//! Windows.UI.Composition tree for the notch:
//! a glass pill (blurred desktop + tint, rounded clip) with a Direct2D surface on top for the content.

use windows::core::{Interface, Result};
use windows::Foundation::Size;
use windows::Graphics::DirectX::{DirectXAlphaMode, DirectXPixelFormat};
use windows::System::DispatcherQueueController;
use windows::UI::Color;
use windows::UI::Composition::Desktop::DesktopWindowTarget;
use windows::UI::Composition::*;
use windows::Win32::Foundation::*;
use windows::Win32::Graphics::Direct2D::Common::D2D1_COLOR_F;
use windows::Win32::Graphics::Direct2D::*;
use windows::Win32::Graphics::Direct3D::D3D_DRIVER_TYPE_HARDWARE;
use windows::Win32::Graphics::Direct3D11::*;
use windows::Win32::Graphics::Dxgi::IDXGIDevice;
use windows::Win32::System::WinRT::Composition::*;
use windows::Win32::System::WinRT::*;
use windows_numerics::{Matrix3x2, Vector2, Vector3};

pub struct Comp {
    _queue: DispatcherQueueController,
    _target: DesktopWindowTarget,
    pill: ContainerVisual,
    shape: CompositionRoundedRectangleGeometry,
    content: SpriteVisual,
    surface: ICompositionDrawingSurfaceInterop,
    pub device: ID2D1Device,
}

fn v2(x: f32, y: f32) -> Vector2 {
    Vector2 { X: x, Y: y }
}

impl Comp {
    /// `w`/`h`: canvas size in pixels. The thread must pump messages (the compositor uses its queue).
    pub fn new(hwnd: HWND, w: f32, h: f32) -> Result<Comp> {
        unsafe {
            let queue = CreateDispatcherQueueController(DispatcherQueueOptions {
                dwSize: size_of::<DispatcherQueueOptions>() as u32,
                threadType: DQTYPE_THREAD_CURRENT,
                apartmentType: DQTAT_COM_NONE,
            })?;
            let compositor = Compositor::new()?;
            let target = compositor.cast::<ICompositorDesktopInterop>()?.CreateDesktopWindowTarget(hwnd, true)?;
            let root = compositor.CreateContainerVisual()?;
            root.SetSize(v2(w, h))?;
            target.SetRoot(&root)?;

            let pill = compositor.CreateContainerVisual()?;
            let shape = compositor.CreateRoundedRectangleGeometry()?;
            pill.SetClip(&compositor.CreateGeometricClipWithGeometry(&shape)?)?;
            root.Children()?.InsertAtTop(&pill)?;

            let layer = |brush: &CompositionBrush| -> Result<()> {
                let v = compositor.CreateSpriteVisual()?;
                v.SetBrush(brush)?;
                v.SetRelativeSizeAdjustment(v2(1.0, 1.0))?;
                pill.Children()?.InsertAtTop(&v)
            };
            // Glass: the blurred desktop behind the window, then a dark tint so white text stays readable.
            layer(&compositor.CreateHostBackdropBrush()?.cast()?)?;
            layer(&compositor.CreateColorBrushWithColor(Color { A: 190, R: 8, G: 9, B: 14 })?.cast()?)?;

            let mut d3d = None;
            D3D11CreateDevice(
                None,
                D3D_DRIVER_TYPE_HARDWARE,
                HMODULE::default(),
                D3D11_CREATE_DEVICE_BGRA_SUPPORT,
                None,
                D3D11_SDK_VERSION,
                Some(&mut d3d),
                None,
                None,
            )?;
            let dxgi: IDXGIDevice = d3d.ok_or_else(windows::core::Error::empty)?.cast()?;
            let device = D2D1CreateDevice(&dxgi, None)?;
            let graphics = compositor.cast::<ICompositorInterop>()?.CreateGraphicsDevice(&device)?;
            let surface = graphics.CreateDrawingSurface(
                Size { Width: w, Height: h },
                DirectXPixelFormat::B8G8R8A8UIntNormalized,
                DirectXAlphaMode::Premultiplied,
            )?;
            let content = compositor.CreateSpriteVisual()?;
            content.SetBrush(&compositor.CreateSurfaceBrushWithSurface(&surface)?)?;
            content.SetSize(v2(w, h))?;
            pill.Children()?.InsertAtTop(&content)?;

            Ok(Comp { _queue: queue, _target: target, pill, shape, content, surface: surface.cast()?, device })
        }
    }

    /// Places the pill (pixels). Its top edge runs above the screen so only the bottom corners are round.
    pub fn set_pill(&self, x: f32, w: f32, h: f32, r: f32) -> Result<()> {
        self.pill.SetOffset(Vector3 { X: x, Y: 0.0, Z: 0.0 })?;
        self.pill.SetSize(v2(w, h))?;
        self.shape.SetOffset(v2(0.0, -r))?;
        self.shape.SetSize(v2(w, h + r))?;
        self.shape.SetCornerRadius(v2(r, r))?;
        // The content surface spans the whole canvas, so cancel the pill's offset.
        self.content.SetOffset(Vector3 { X: -x, Y: 0.0, Z: 0.0 })
    }

    /// Starts drawing on the content surface; draw in canvas DIPs, then call `end`.
    /// Do not call BeginDraw/EndDraw on the returned context, the surface owns them.
    pub fn begin(&self, dpi: f32) -> Result<ID2D1DeviceContext> {
        unsafe {
            let mut off = POINT::default();
            let dc: ID2D1DeviceContext = self.surface.BeginDraw(None, &mut off)?;
            dc.SetDpi(dpi, dpi);
            let s = dpi / 96.0;
            dc.SetTransform(&Matrix3x2 { M11: 1.0, M12: 0.0, M21: 0.0, M22: 1.0, M31: off.x as f32 / s, M32: off.y as f32 / s });
            dc.SetTextAntialiasMode(D2D1_TEXT_ANTIALIAS_MODE_GRAYSCALE);
            dc.Clear(Some(&D2D1_COLOR_F { r: 0.0, g: 0.0, b: 0.0, a: 0.0 }));
            Ok(dc)
        }
    }

    pub fn end(&self) -> Result<()> {
        unsafe { self.surface.EndDraw() }
    }
}
