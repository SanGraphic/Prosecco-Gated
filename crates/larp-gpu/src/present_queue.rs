// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Moriz Brasco (AMER — https://github.com/MorizBrasco/amer)
// Per GNU GPL v3.0 (Sections 4, 5 & 7b), copies and forks must preserve this notice.
//! Prosecco adaptation of AMER b027bfc. The presenter owns the queue for
//! the lifetime of its swap chain. FSR uses its private fence timeline for
//! generated pictures. For plain frames the graphics queue renders into
//! staging, then this queue copies staging to the real DXGI back buffer.
//! Only the queue passed to CreateSwapChainForHwnd may write that buffer.

use windows::Win32::Graphics::Direct3D12::*;
use windows::Win32::Graphics::Dxgi::Common::{DXGI_FORMAT, DXGI_SAMPLE_DESC};
use windows::core::{Interface, Result};

fn wanted(value: Option<&str>, nvidia: bool, wine: bool, proxy: bool) -> bool {
    value.map(str::trim) == Some("1") && nvidia && !wine && !proxy
}

#[test]
fn only_explicit_native_nvidia_plain_swap_chains_are_eligible() {
    for value in [None, Some(""), Some("0"), Some("yes"), Some("fallback")] {
        assert!(!wanted(value, true, false, false));
    }
    assert!(wanted(Some(" 1 "), true, false, false));
    assert!(!wanted(Some("1"), false, false, false));
    assert!(!wanted(Some("1"), true, true, false));
    assert!(!wanted(Some("1"), true, false, true));
}

struct CopyList {
    allocator: ID3D12CommandAllocator,
    list: ID3D12GraphicsCommandList,
    until: u64,
}

pub(crate) struct PresentQueue {
    pub(crate) queue: ID3D12CommandQueue,
    pub(crate) staging: ID3D12Resource,
    drawn: ID3D12Fence,
    copied: ID3D12Fence,
    serial: u64,
    copies: Vec<CopyList>,
}

fn texture(device: &ID3D12Device, width: u32, height: u32, format: DXGI_FORMAT) -> Result<ID3D12Resource> {
    let desc = D3D12_RESOURCE_DESC {
        Dimension: D3D12_RESOURCE_DIMENSION_TEXTURE2D,
        Width: width.into(),
        Height: height,
        DepthOrArraySize: 1,
        MipLevels: 1,
        Format: format,
        SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
        Flags: D3D12_RESOURCE_FLAG_ALLOW_RENDER_TARGET,
        ..Default::default()
    };
    let heap = D3D12_HEAP_PROPERTIES { Type: D3D12_HEAP_TYPE_DEFAULT, ..Default::default() };
    let mut out: Option<ID3D12Resource> = None;
    // SAFETY: single-sample color texture matching the swap chain.
    unsafe {
        device.CreateCommittedResource(&heap, D3D12_HEAP_FLAG_NONE, &desc, D3D12_RESOURCE_STATE_PRESENT, None, &mut out)?;
    }
    let resource = out.ok_or_else(|| windows::core::Error::from(windows::Win32::Foundation::E_FAIL))?;
    crate::hostmem::committed(crate::hostmem::Pool::Textures, &heap, &resource);
    Ok(resource)
}

impl PresentQueue {
    pub(crate) fn try_new(host: &crate::host::Host, proxy: bool, width: u32, height: u32, format: DXGI_FORMAT) -> Option<Self> {
        let value = std::env::var("LARP_PRESENT_QUEUE").ok()?;
        let (nvidia, wine) = crate::vendor::present_queue_facts(host);
        if !wanted(Some(&value), nvidia, wine, proxy) {
            tracing::info!(proxy, nvidia, "dedicated present queue inactive");
            return None;
        }
        let device = &host.device;
        let create = || -> Result<Self> {
            // SAFETY: the presenter retains the device and owns these objects.
            unsafe {
                Ok(Self {
                    queue: device.CreateCommandQueue(&D3D12_COMMAND_QUEUE_DESC {
                        Type: D3D12_COMMAND_LIST_TYPE_DIRECT,
                        Priority: D3D12_COMMAND_QUEUE_PRIORITY_HIGH.0,
                        ..Default::default()
                    })?,
                    staging: texture(device, width, height, format)?,
                    drawn: device.CreateFence(0, D3D12_FENCE_FLAG_NONE)?,
                    copied: device.CreateFence(0, D3D12_FENCE_FLAG_NONE)?,
                    serial: 0,
                    copies: Vec::new(),
                })
            }
        };
        create().inspect_err(|error| tracing::warn!(%error, "dedicated present queue unavailable, using graphics")).ok()
    }

    /// Called with the presenter locked, after settling graphics and quiescing the FSR pacer.
    /// Keep the original staging texture if DXGI refuses the resize.
    pub(crate) fn prepare_resize(&mut self, device: &ID3D12Device, width: u32, height: u32, format: DXGI_FORMAT) -> Result<ID3D12Resource> {
        // SAFETY: signal after all issued copies and presents. A bounded CPU
        // wait avoids releasing buffers still in use or hanging after device loss.
        unsafe {
            self.queue.Signal(&self.copied, self.serial + 1)?;
            self.serial += 1;
            let start = std::time::Instant::now();
            loop {
                let done = self.copied.GetCompletedValue();
                if done == u64::MAX {
                    return Err(windows::Win32::Graphics::Dxgi::DXGI_ERROR_DEVICE_REMOVED.into());
                }
                if done >= self.serial {
                    break;
                }
                if start.elapsed().as_secs() >= 5 {
                    return Err(windows::Win32::Foundation::E_FAIL.into());
                }
                std::thread::sleep(std::time::Duration::from_millis(1));
            }
        }
        self.copies.clear();
        texture(device, width, height, format)
    }

    pub(crate) fn before_draw(&self, graphics: &ID3D12CommandQueue) -> Result<()> {
        if self.serial != 0 {
            // SAFETY: the previous copy has already enqueued its signal.
            unsafe { graphics.Wait(&self.copied, self.serial)? };
        }
        Ok(())
    }

    pub(crate) fn copy(&mut self, device: &ID3D12Device, graphics: &ID3D12CommandQueue, back: &ID3D12Resource) -> Result<()> {
        use crate::host::transition;
        // SAFETY: serialized by the presenter. Only reset a completed allocator.
        // Graphics has already submitted its write and restored staging to PRESENT.
        unsafe {
            let done = self.copied.GetCompletedValue();
            if done == u64::MAX {
                return Err(windows::Win32::Graphics::Dxgi::DXGI_ERROR_DEVICE_REMOVED.into());
            }
            let entry = match self.copies.iter_mut().find(|c| c.until <= done) {
                Some(entry) => {
                    entry.allocator.Reset()?;
                    entry.list.Reset(&entry.allocator, None)?;
                    entry
                }
                None => {
                    let allocator: ID3D12CommandAllocator = device.CreateCommandAllocator(D3D12_COMMAND_LIST_TYPE_DIRECT)?;
                    let list = device.CreateCommandList(0, D3D12_COMMAND_LIST_TYPE_DIRECT, &allocator, None)?;
                    self.copies.push(CopyList { allocator, list, until: 0 });
                    self.copies.last_mut().unwrap()
                }
            };
            let list = &entry.list;
            list.ResourceBarrier(&[
                transition(&self.staging, D3D12_RESOURCE_STATE_PRESENT, D3D12_RESOURCE_STATE_COPY_SOURCE),
                transition(back, D3D12_RESOURCE_STATE_PRESENT, D3D12_RESOURCE_STATE_COPY_DEST),
            ]);
            list.CopyResource(back, &self.staging);
            list.ResourceBarrier(&[
                transition(&self.staging, D3D12_RESOURCE_STATE_COPY_SOURCE, D3D12_RESOURCE_STATE_PRESENT),
                transition(back, D3D12_RESOURCE_STATE_COPY_DEST, D3D12_RESOURCE_STATE_PRESENT),
            ]);
            list.Close()?;
            let next = self.serial + 1;
            graphics.Signal(&self.drawn, next)?;
            self.queue.Wait(&self.drawn, next)?;
            crate::residency::execute(&self.queue, &[Some(list.cast()?)]);
            self.queue.Signal(&self.copied, next)?;
            self.serial = next;
            entry.until = next;
        }
        Ok(())
    }
}
