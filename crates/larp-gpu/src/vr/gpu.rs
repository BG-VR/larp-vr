//! The `larp-vr` thread's drawing: the newest picture into a swapchain
//! image, flat (one view) or as two eyes made from the title's depth.
//!
//! The two eyes are made from one picture and its depth (depth-image-based
//! rendering): each pixel of an eye is looked for along its row in the
//! picture, where a point at distance `z` stands `a / z - b` pixels to the
//! side (left eye: to the right; right eye: to the left), the nearest point
//! that lands on the pixel winning. `b = 0` makes two parallel cameras an
//! eye-distance apart (`immersive`); `b > 0` puts the points at distance
//! `a / b` in the screen's plane, nearer ones in front of it and farther
//! ones behind (`screen`). Where the title's interface covers the picture
//! (it differs from the colour without the interface), the interface's own
//! distance is used, so it stays flat and readable.
//!
//! Every draw writes linear light: the swapchain's sRGB format encodes it.

use windows::Win32::Foundation::{CloseHandle, HANDLE, RECT};
use windows::Win32::Graphics::Direct3D12::*;
use windows::Win32::Graphics::Dxgi::Common::*;
use windows::Win32::System::Threading::{CreateEventW, WaitForSingleObject};
use windows::core::Interface;

use super::{Picture, transition};

const SOURCE: &str = r#"
Texture2D<float4> full : register(t0);
Texture2D<float4> bare : register(t1);
Texture2D<float> depth : register(t2);
SamplerState smooth : register(s0);
cbuffer Params : register(b0) {
    uint mode;
    float paper_white_nits;
    float eye_sign;
    float a_px;
    float b_px;
    float umax_px;
    float near_z;
    float far_z;
    uint inverted;
    uint use_bare;
    float u_hud_px;
    float out_width;
    float render_w;
    float render_h;
    float umin_px;
    float hud_threshold;
};
struct Corner {
    float4 at : SV_Position;
    float2 uv : TEXCOORD0;
};
Corner corner(uint i : SV_VertexID) {
    Corner c;
    c.uv = float2(float(i & 1), float(i >> 1)) * 2.0;
    c.at = float4(c.uv.x * 2.0 - 1.0, 1.0 - c.uv.y * 2.0, 0.0, 1.0);
    return c;
}
float3 srgb_to_linear(float3 c) {
    c = saturate(c);
    return lerp(c / 12.92, pow((c + 0.055) / 1.055, 2.4), step(0.04045, c));
}
float3 pq_to_linear(float3 pq) {
    float3 p = pow(max(pq, 0.0), 1.0 / 78.84375);
    float3 num = max(p - 0.8359375, 0.0);
    float3 den = max(18.8515625 - 18.6875 * p, 1e-6);
    return pow(num / den, 1.0 / 0.1593017578125) * 10000.0;
}
float3 decode(float3 rgb) {
    if (mode == 1u) {
        // scRGB: linear already.
        return max(rgb, 0.0);
    }
    if (mode == 2u) {
        // HDR10: PQ in BT.2020, to linear BT.709 with paper white at 1.
        float3 n = pq_to_linear(rgb) / paper_white_nits;
        return max(float3(
            1.6604910 * n.r - 0.5876411 * n.g - 0.0728499 * n.b,
           -0.1245505 * n.r + 1.1328999 * n.g - 0.0083494 * n.b,
           -0.0181508 * n.r - 0.1005789 * n.g + 1.1187297 * n.b), 0.0);
    }
    return srgb_to_linear(rgb);
}
float4 flat(Corner c) : SV_Target {
    return float4(decode(full.SampleLevel(smooth, c.uv, 0).rgb), 1.0);
}
float distance_at(float d) {
    // The title's depth, to a distance along the view (its planes; the far
    // one may be endless).
    if (inverted != 0u) {
        return far_z > 1e6 ? near_z / max(d, 1e-7)
                           : near_z * far_z / max(near_z + d * (far_z - near_z), 1e-7);
    }
    return far_z > 1e6 ? near_z / max(1.0 - d, 1e-7)
                       : near_z * far_z / max(far_z - d * (far_z - near_z), 1e-7);
}
// How far the point of the picture at column `x` (pixels) of row `v`
// stands to the side in this eye.
float shift_at(float x, float v) {
    float2 uv = float2(x / out_width, v);
    if (uv.x < 0.0 || uv.x > 1.0) {
        return umin_px;
    }
    if (use_bare != 0u) {
        float3 a = full.SampleLevel(smooth, uv, 0).rgb;
        float3 b = bare.SampleLevel(smooth, uv, 0).rgb;
        float3 apart = abs(a - b);
        if (max(apart.r, max(apart.g, apart.b)) > hud_threshold) {
            return u_hud_px;
        }
    }
    int2 p = int2(min(uv * float2(render_w, render_h), float2(render_w - 1.0, render_h - 1.0)));
    float z = distance_at(depth.Load(int3(p, 0)));
    return clamp(a_px / max(z, 1e-4) - b_px, umin_px, umax_px);
}
float4 eye(Corner c) : SV_Target {
    float x = c.uv.x * out_width;
    float v = c.uv.y;
    const uint STEPS = 40u;
    float stride = (umax_px - umin_px) / float(STEPS);
    float hit = umin_px;
    float missed = umax_px;
    // From the nearest a point can be to the farthest: the first point
    // found that reaches this pixel is the one in front.
    [loop] for (uint i = 0u; i <= STEPS; i++) {
        float t = umax_px - stride * float(i);
        if (shift_at(x - eye_sign * t, v) >= t) {
            hit = t;
            break;
        }
        missed = t;
    }
    if (hit < missed) {
        float lo = hit;
        float hi = missed;
        [unroll] for (uint k = 0u; k < 5u; k++) {
            float mid = 0.5 * (lo + hi);
            if (shift_at(x - eye_sign * mid, v) >= mid) {
                lo = mid;
            } else {
                hi = mid;
            }
        }
        hit = lo;
    }
    float2 uv = float2((x - eye_sign * hit) / out_width, v);
    if (uv.x < 0.0 || uv.x > 1.0) {
        return float4(0.0, 0.0, 0.0, 1.0);
    }
    return float4(decode(full.SampleLevel(smooth, uv, 0).rgb), 1.0);
}
"#;

/// The draw's constants, as the shader's `Params`.
#[repr(C)]
#[derive(Clone, Copy, Default, Debug)]
pub(crate) struct Params {
    pub mode: u32,
    pub paper_white: f32,
    pub eye_sign: f32,
    pub a_px: f32,
    pub b_px: f32,
    pub umax_px: f32,
    pub near: f32,
    pub far: f32,
    pub inverted: u32,
    pub use_bare: u32,
    pub u_hud_px: f32,
    pub out_width: f32,
    pub render_w: f32,
    pub render_h: f32,
    pub umin_px: f32,
    pub hud_threshold: f32,
}
const PARAMS: u32 = (size_of::<Params>() / 4) as u32;
const _: () = assert!(PARAMS == 16);

/// One draw: into `rect` of the image, flat or as an eye.
pub(crate) struct Draw {
    pub rect: [u32; 4],
    pub eye: bool,
    pub params: Params,
}

/// The `larp-vr` thread's D3D12 objects.
pub(crate) struct Gpu {
    device: ID3D12Device,
    queue: ID3D12CommandQueue,
    allocator: ID3D12CommandAllocator,
    list: ID3D12GraphicsCommandList,
    fence: ID3D12Fence,
    /// The value the last draw signals; waited for before the next.
    sent: u64,
    event: HANDLE,
    root: ID3D12RootSignature,
    flat: ID3D12PipelineState,
    eye: ID3D12PipelineState,
    views: ID3D12DescriptorHeap,
    step: u32,
    targets: ID3D12DescriptorHeap,
    /// The swapchain's format, which the target views use.
    format: DXGI_FORMAT,
    /// What the last draw read, held until that draw has run.
    reading: Vec<ID3D12Resource>,
}

impl Gpu {
    pub(crate) fn new(
        device: &ID3D12Device,
        queue: &ID3D12CommandQueue,
        format: DXGI_FORMAT,
    ) -> windows::core::Result<Gpu> {
        use windows::core::s;
        let range = D3D12_DESCRIPTOR_RANGE {
            RangeType: D3D12_DESCRIPTOR_RANGE_TYPE_SRV,
            NumDescriptors: 3,
            BaseShaderRegister: 0,
            RegisterSpace: 0,
            OffsetInDescriptorsFromTableStart: D3D12_DESCRIPTOR_RANGE_OFFSET_APPEND,
        };
        let params = [
            D3D12_ROOT_PARAMETER {
                ParameterType: D3D12_ROOT_PARAMETER_TYPE_DESCRIPTOR_TABLE,
                Anonymous: D3D12_ROOT_PARAMETER_0 {
                    DescriptorTable: D3D12_ROOT_DESCRIPTOR_TABLE {
                        NumDescriptorRanges: 1,
                        pDescriptorRanges: &range,
                    },
                },
                ShaderVisibility: D3D12_SHADER_VISIBILITY_PIXEL,
            },
            D3D12_ROOT_PARAMETER {
                ParameterType: D3D12_ROOT_PARAMETER_TYPE_32BIT_CONSTANTS,
                Anonymous: D3D12_ROOT_PARAMETER_0 {
                    Constants: D3D12_ROOT_CONSTANTS {
                        ShaderRegister: 0,
                        RegisterSpace: 0,
                        Num32BitValues: PARAMS,
                    },
                },
                ShaderVisibility: D3D12_SHADER_VISIBILITY_PIXEL,
            },
        ];
        let sampler = D3D12_STATIC_SAMPLER_DESC {
            Filter: D3D12_FILTER_MIN_MAG_MIP_LINEAR,
            AddressU: D3D12_TEXTURE_ADDRESS_MODE_CLAMP,
            AddressV: D3D12_TEXTURE_ADDRESS_MODE_CLAMP,
            AddressW: D3D12_TEXTURE_ADDRESS_MODE_CLAMP,
            ComparisonFunc: D3D12_COMPARISON_FUNC_NEVER,
            MaxLOD: f32::MAX,
            ShaderRegister: 0,
            RegisterSpace: 0,
            ShaderVisibility: D3D12_SHADER_VISIBILITY_PIXEL,
            ..Default::default()
        };
        let desc = D3D12_ROOT_SIGNATURE_DESC {
            NumParameters: params.len() as u32,
            pParameters: params.as_ptr(),
            NumStaticSamplers: 1,
            pStaticSamplers: &sampler,
            Flags: D3D12_ROOT_SIGNATURE_FLAG_NONE,
        };
        let vs = crate::host::compile(SOURCE, s!("corner"), s!("vs_5_1"))?;
        let flat_ps = crate::host::compile(SOURCE, s!("flat"), s!("ps_5_1"))?;
        let eye_ps = crate::host::compile(SOURCE, s!("eye"), s!("ps_5_1"))?;
        // SAFETY: descriptions point at live data through each call; the
        // blob's bytes are used before it is dropped.
        unsafe {
            let mut blob: Option<windows::Win32::Graphics::Direct3D::ID3DBlob> = None;
            D3D12SerializeRootSignature(&desc, D3D_ROOT_SIGNATURE_VERSION_1, &mut blob, None)?;
            let blob = blob.ok_or_else(windows::core::Error::empty)?;
            let bytes = std::slice::from_raw_parts(
                blob.GetBufferPointer().cast::<u8>(),
                blob.GetBufferSize(),
            );
            let root: ID3D12RootSignature = device.CreateRootSignature(0, bytes)?;
            let pipeline = |ps: &[u8]| -> windows::core::Result<ID3D12PipelineState> {
                let code = |bytes: &[u8]| D3D12_SHADER_BYTECODE {
                    pShaderBytecode: bytes.as_ptr().cast(),
                    BytecodeLength: bytes.len(),
                };
                let mut blending = D3D12_BLEND_DESC::default();
                blending.RenderTarget[0].RenderTargetWriteMask =
                    D3D12_COLOR_WRITE_ENABLE_ALL.0 as u8;
                let mut formats = [DXGI_FORMAT_UNKNOWN; 8];
                formats[0] = format;
                device.CreateGraphicsPipelineState(&D3D12_GRAPHICS_PIPELINE_STATE_DESC {
                    pRootSignature: std::mem::transmute_copy(&root),
                    VS: code(&vs[..]),
                    PS: code(ps),
                    BlendState: blending,
                    SampleMask: u32::MAX,
                    RasterizerState: D3D12_RASTERIZER_DESC {
                        FillMode: D3D12_FILL_MODE_SOLID,
                        CullMode: D3D12_CULL_MODE_NONE,
                        DepthClipEnable: true.into(),
                        ..Default::default()
                    },
                    PrimitiveTopologyType: D3D12_PRIMITIVE_TOPOLOGY_TYPE_TRIANGLE,
                    NumRenderTargets: 1,
                    RTVFormats: formats,
                    SampleDesc: DXGI_SAMPLE_DESC {
                        Count: 1,
                        Quality: 0,
                    },
                    ..Default::default()
                })
            };
            let flat = pipeline(&flat_ps)?;
            let eye = pipeline(&eye_ps)?;
            let views: ID3D12DescriptorHeap =
                device.CreateDescriptorHeap(&D3D12_DESCRIPTOR_HEAP_DESC {
                    Type: D3D12_DESCRIPTOR_HEAP_TYPE_CBV_SRV_UAV,
                    NumDescriptors: 3,
                    Flags: D3D12_DESCRIPTOR_HEAP_FLAG_SHADER_VISIBLE,
                    NodeMask: 0,
                })?;
            let targets: ID3D12DescriptorHeap =
                device.CreateDescriptorHeap(&D3D12_DESCRIPTOR_HEAP_DESC {
                    Type: D3D12_DESCRIPTOR_HEAP_TYPE_RTV,
                    NumDescriptors: 1,
                    Flags: D3D12_DESCRIPTOR_HEAP_FLAG_NONE,
                    NodeMask: 0,
                })?;
            let allocator: ID3D12CommandAllocator =
                device.CreateCommandAllocator(D3D12_COMMAND_LIST_TYPE_DIRECT)?;
            let list: ID3D12GraphicsCommandList =
                device.CreateCommandList(0, D3D12_COMMAND_LIST_TYPE_DIRECT, &allocator, None)?;
            list.Close()?;
            let fence: ID3D12Fence = device.CreateFence(0, D3D12_FENCE_FLAG_NONE)?;
            let event = CreateEventW(None, false, false, None)?;
            Ok(Gpu {
                device: device.clone(),
                queue: queue.clone(),
                allocator,
                list,
                fence,
                sent: 0,
                event,
                root,
                flat,
                eye,
                step: device
                    .GetDescriptorHandleIncrementSize(D3D12_DESCRIPTOR_HEAP_TYPE_CBV_SRV_UAV),
                views,
                targets,
                format,
                reading: Vec::new(),
            })
        }
    }

    /// Waits until the last draw has run.
    pub(crate) fn idle(&mut self) {
        // SAFETY: our fence and event.
        unsafe {
            if self.fence.GetCompletedValue() < self.sent
                && self
                    .fence
                    .SetEventOnCompletion(self.sent, self.event)
                    .is_ok()
            {
                WaitForSingleObject(self.event, 5000);
            }
        }
        self.reading.clear();
    }

    /// Records `draws` of `picture` into `image`, a swapchain image in the
    /// render target state (where the runtime hands it over and takes it
    /// back), and submits them.
    pub(crate) fn draw(
        &mut self,
        picture: &Picture,
        image: &ID3D12Resource,
        draws: &[Draw],
    ) -> windows::core::Result<()> {
        self.idle();
        // The three views: the picture, the colour without the interface
        // (the picture again where there is none), the depth (the picture
        // again where there is none: only eye draws read it, and only with
        // depth).
        let bare = picture.bare.as_ref().unwrap_or(&picture.texture);
        let srv = |texture: &ID3D12Resource, format: DXGI_FORMAT, at: u32| {
            let view = D3D12_SHADER_RESOURCE_VIEW_DESC {
                Format: format,
                ViewDimension: D3D12_SRV_DIMENSION_TEXTURE2D,
                Shader4ComponentMapping: D3D12_DEFAULT_SHADER_4_COMPONENT_MAPPING,
                Anonymous: D3D12_SHADER_RESOURCE_VIEW_DESC_0 {
                    Texture2D: D3D12_TEX2D_SRV {
                        MostDetailedMip: 0,
                        MipLevels: 1,
                        ..Default::default()
                    },
                },
            };
            // SAFETY: a slot of our heap and a live texture.
            unsafe {
                let mut cpu = self.views.GetCPUDescriptorHandleForHeapStart();
                cpu.ptr += (at * self.step) as usize;
                self.device
                    .CreateShaderResourceView(texture, Some(&view), cpu);
            }
        };
        srv(&picture.texture, picture.format, 0);
        srv(bare, picture.format, 1);
        match &picture.depth {
            Some(depth) => srv(&depth.texture, depth.view_format, 2),
            None => srv(&picture.texture, picture.format, 2),
        }
        let mut read = vec![picture.texture.clone(), bare.clone()];
        if let Some(depth) = &picture.depth {
            read.push(depth.texture.clone());
        }
        // SAFETY: our own list, allocator, heaps and pipelines; live
        // resources in the states named; the allocator's last list has run.
        unsafe {
            self.allocator.Reset()?;
            self.list.Reset(&self.allocator, &self.flat)?;
            let target_view = D3D12_RENDER_TARGET_VIEW_DESC {
                Format: self.format,
                ViewDimension: D3D12_RTV_DIMENSION_TEXTURE2D,
                Anonymous: D3D12_RENDER_TARGET_VIEW_DESC_0 {
                    Texture2D: D3D12_TEX2D_RTV {
                        MipSlice: 0,
                        PlaneSlice: 0,
                    },
                },
            };
            let target = self.targets.GetCPUDescriptorHandleForHeapStart();
            self.device
                .CreateRenderTargetView(image, Some(&target_view), target);
            let list = &self.list;
            let to_read: Vec<_> = read
                .iter()
                .map(|t| {
                    transition(
                        t,
                        D3D12_RESOURCE_STATE_COMMON,
                        D3D12_RESOURCE_STATE_PIXEL_SHADER_RESOURCE,
                    )
                })
                .collect();
            list.ResourceBarrier(&dedup(to_read));
            list.SetDescriptorHeaps(&[Some(self.views.clone())]);
            list.SetGraphicsRootSignature(&self.root);
            list.SetGraphicsRootDescriptorTable(0, self.views.GetGPUDescriptorHandleForHeapStart());
            list.OMSetRenderTargets(1, Some(&target), false, None);
            list.IASetPrimitiveTopology(
                windows::Win32::Graphics::Direct3D::D3D_PRIMITIVE_TOPOLOGY(4),
            );
            for draw in draws {
                let [x, y, w, h] = draw.rect;
                list.SetPipelineState(if draw.eye { &self.eye } else { &self.flat });
                list.SetGraphicsRoot32BitConstants(
                    1,
                    PARAMS,
                    std::ptr::from_ref(&draw.params).cast(),
                    0,
                );
                list.RSSetViewports(&[D3D12_VIEWPORT {
                    TopLeftX: x as f32,
                    TopLeftY: y as f32,
                    Width: w as f32,
                    Height: h as f32,
                    MinDepth: 0.0,
                    MaxDepth: 1.0,
                }]);
                list.RSSetScissorRects(&[RECT {
                    left: x as i32,
                    top: y as i32,
                    right: (x + w) as i32,
                    bottom: (y + h) as i32,
                }]);
                list.DrawInstanced(3, 1, 0, 0);
            }
            let to_rest: Vec<_> = read
                .iter()
                .map(|t| {
                    transition(
                        t,
                        D3D12_RESOURCE_STATE_PIXEL_SHADER_RESOURCE,
                        D3D12_RESOURCE_STATE_COMMON,
                    )
                })
                .collect();
            list.ResourceBarrier(&dedup(to_rest));
            list.Close()?;
            self.queue
                .ExecuteCommandLists(&[Some(list.cast::<ID3D12CommandList>()?)]);
            self.sent += 1;
            self.queue.Signal(&self.fence, self.sent)?;
        }
        self.reading = read;
        Ok(())
    }
}

/// `barriers` with one per resource (the picture stands in for missing
/// ones): a resource is moved once.
fn dedup(barriers: Vec<D3D12_RESOURCE_BARRIER>) -> Vec<D3D12_RESOURCE_BARRIER> {
    let mut seen: Vec<usize> = Vec::new();
    barriers
        .into_iter()
        .filter(|b| {
            // SAFETY: a transition barrier, as made by `transition`.
            let at =
                unsafe { std::mem::transmute_copy::<_, usize>(&b.Anonymous.Transition.pResource) };
            if seen.contains(&at) {
                false
            } else {
                seen.push(at);
                true
            }
        })
        .collect()
}

impl Drop for Gpu {
    fn drop(&mut self) {
        self.idle();
        // SAFETY: our event, no longer waited on.
        unsafe {
            let _ = CloseHandle(self.event);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_headset_draws_compile() {
        use windows::core::s;
        crate::host::compile(SOURCE, s!("corner"), s!("vs_5_1")).expect("vertex shader");
        crate::host::compile(SOURCE, s!("flat"), s!("ps_5_1")).expect("flat pixel shader");
        crate::host::compile(SOURCE, s!("eye"), s!("ps_5_1")).expect("eye pixel shader");
    }
}
