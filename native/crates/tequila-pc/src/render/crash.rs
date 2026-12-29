//! What is known of a card that stopped answering: why, and with `LARP_D3D12_DRED=1` the address it could not read, what lies there, and what
//! it was at. (`LARP_D3D12_DRED=faults`: the address alone, which costs next to nothing;
//! `hw`: the commands too, but nobody notes whose they are.)
//!
//! The runtime then keeps the kinds of the commands of each list and how many of them the card has finished, but not whose they are. So each
//! piece of our work has a marker in front of it, and what the markers stand for is kept here: the n-th marker in what the runtime kept of a
//! list is the n-th name of ours.
use std::collections::BTreeMap;
use std::fmt::Write;
use std::sync::atomic::{AtomicBool, Ordering::AcqRel};
use std::sync::{Mutex, MutexGuard, OnceLock, PoisonError};

use windows::Win32::Graphics::Direct3D12::*;
use windows::Win32::Graphics::Dxgi::DXGI_ERROR_DEVICE_REMOVED;
use windows::core::Interface;

use super::recorder::Open;

/// The names of the markers of each list, by the list's address, from when it was recorded last.
static LISTS: Mutex<BTreeMap<usize, Vec<String>>> = Mutex::new(BTreeMap::new());

fn lists() -> MutexGuard<'static, BTreeMap<usize, Vec<String>>> {
    LISTS.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Whether the runtime keeps the commands. (`super::card` switches it on, before there is a device.)
pub(crate) fn crumbs() -> bool {
    kept()[1]
}

/// Whether we note whose they are.
pub(crate) fn on() -> bool {
    kept()[2]
}

/// Whether it keeps what it can say of an address the card could not read.
pub(crate) fn watched() -> bool {
    kept()[0]
}

fn kept() -> [bool; 3] {
    static KEPT: OnceLock<[bool; 3]> = OnceLock::new();
    *KEPT.get_or_init(|| std::env::var_os("LARP_D3D12_DRED").map_or([false; 3], |what| [true, what != "faults", what != "faults" && what != "hw"]))
}

/// What follows in the list is this.
pub(super) fn mark(open: &mut Open, name: String) {
    // (A text nobody reads, as the runtime wants one: two letters of 16 bits, the second its end.)
    const TEXT: [u16; 2] = [b'.' as u16, 0];
    // SAFETY: a list that is being recorded; the text is copied.
    unsafe { open.list.SetMarker(0, Some(TEXT.as_ptr().cast()), 4) };
    open.crumbs.push(name);
}

/// The list is about to run.
pub(super) fn sent(open: &mut Open) {
    if on() {
        lists().insert(open.list.as_raw() as usize, std::mem::take(&mut open.crumbs));
    }
}

/// Who can say what lies at one of the card's addresses.
type Where = Box<dyn Fn(u64) -> Option<String> + Send + Sync>;
static WHERE: OnceLock<Where> = OnceLock::new();

/// `says` is asked what lies at the address a card could not read.
pub(crate) fn ask(says: Where) {
    let _ = WHERE.set(says);
}

// One terminal report across presentation, submission and the mapping worker.
static STOPPING: AtomicBool = AtomicBool::new(false);

pub(super) fn stopping() -> bool {
    STOPPING.load(std::sync::atomic::Ordering::Acquire)
}

/// The device is gone (`what` met it): what is known of that is written down once, by whoever is first, and the game ends. Whoever comes later waits
/// for that: the driver is not asked twice.
pub(crate) fn ended(device: &ID3D12Device, what: &str) -> ! {
    finish(device, what, None)
}

/// A failed synchronization call is terminal for its dependent work even if
/// D3D12 still considers the device healthy. Preserve the actual HRESULT.
#[cold]
pub(super) fn dependency(device: &ID3D12Device, what: &str, hr: u32) -> ! {
    finish(device, what, Some(hr))
}

#[cold]
fn finish(device: &ID3D12Device, what: &str, dependency_hr: Option<u32>) -> ! {
    if STOPPING.swap(true, AcqRel) {
        loop {
            std::thread::park();
        }
    }
    // Log the first observation before asking the driver for diagnostics.
    if let Some(hr) = dependency_hr {
        tracing::error!(hr, "PC renderer: GPU dependency failed: {what}");
    }
    // SAFETY: a plain query.
    let removed = unsafe { device.GetDeviceRemovedReason() }.err().map(|why| why.code().0 as u32);
    if let (None, Some(hr)) = (removed, dependency_hr) {
        crate::system::lost(&format!("{what}; dependency_hresult={hr:#010x}; device removal unconfirmed"), hr);
    }
    super::neural::lost();
    let code = removed.unwrap_or(DXGI_ERROR_DEVICE_REMOVED.0 as u32);
    // (Last, as the launcher looks for it: what it shows of the end goes by this number, whatever language Windows' text is in.)
    crate::system::lost(&format!("{what}{}; dxgi_removal_reason={code:#010x}", told(device)), code)
}

/// All that is known of a device that is gone, for the end of a message.
pub(crate) fn told(device: &ID3D12Device) -> String {
    let mut text = String::new();
    // SAFETY: a plain query.
    if let Err(why) = unsafe { device.GetDeviceRemovedReason() } {
        let _ = write!(text, "; the card's device is gone: {why} ({:#010x})", why.code().0);
    }
    text += super::trail::stopped();
    if watched() {
        text += &fault(device);
    }
    if crumbs() {
        text += &lists_of(device);
    }
    text
}

/// The address the card could not read, what is there now, and what was there and went lately.
fn fault(device: &ID3D12Device) -> String {
    let Ok(kept) = device.cast::<ID3D12DeviceRemovedExtendedData>() else { return "; the runtime keeps nothing".into() };
    // SAFETY: what the runtime kept is there as long as the device; the nodes are walked as they are linked, their names end with a nought.
    unsafe {
        let found = match kept.GetPageFaultAllocationOutput() {
            Ok(found) if found.PageFaultVA != 0 => found,
            Ok(_) => return "; no address it could not read".into(),
            Err(e) => return format!("; nothing of an address it could not read ({e})"),
        };
        let mut text = format!("; it could not read {:#x}", found.PageFaultVA);
        if let Some(what) = WHERE.get().and_then(|says| says(found.PageFaultVA)) {
            let _ = write!(text, ": {what}");
        }
        for (what, mut node) in [("there now", found.pHeadExistingAllocationNode), ("gone lately", found.pHeadRecentFreedAllocationNode)] {
            let mut all = Vec::new();
            while let Some(n) = node.as_ref()
                && all.len() < 12
            {
                let name = if n.ObjectNameW.is_null() { "without a name".into() } else { n.ObjectNameW.to_string().unwrap_or_default() };
                all.push(format!("{name} (kind {})", n.AllocationType.0));
                node = n.pNext;
            }
            let _ = write!(text, "; {what}: {}", if all.is_empty() { "nothing".into() } else { all.join(", ") });
        }
        text
    }
}

/// What the runtime kept of our lists the card did not finish.
fn lists_of(device: &ID3D12Device) -> String {
    let mut text = String::new();
    let Ok(kept) = device.cast::<ID3D12DeviceRemovedExtendedData>() else { return text };
    // SAFETY: what the runtime kept is there as long as the device; the nodes are walked as they are linked, each record has its count.
    unsafe {
        let Ok(crumbs) = kept.GetAutoBreadcrumbsOutput() else { return text };
        let lists = lists();
        let mut waiting = 0u32;
        let mut node = crumbs.pHeadAutoBreadcrumbNode;
        while let Some(n) = node.as_ref() {
            node = n.pNext;
            let done = n.pLastBreadcrumbValue.as_ref().map_or(0, |&d| d as usize);
            let names = n.pCommandList.as_ref().and_then(|l| lists.get(&(l.as_raw() as usize)));
            // (With names a list without any is none of ours.)
            if names.is_none() && on() {
                continue;
            }
            let names = names.map_or(&[][..], |names| names);
            if done == 0 || done >= n.BreadcrumbCount as usize || n.pCommandHistory.is_null() {
                waiting += u32::from(done == 0 && n.BreadcrumbCount != 0);
                continue;
            }
            let history = std::slice::from_raw_parts(n.pCommandHistory, n.BreadcrumbCount as usize);
            let _ = write!(text, "; a list stopped at command {done} of {}: {}", history.len(), at(history, names, done));
        }
        if waiting != 0 {
            let _ = write!(text, "; {waiting} lists with no command done");
        }
    }
    text
}

// Darner 667a533 (GPL-3.0-or-later). A fault can point into the
// descriptor address range even for a descriptor index beyond the last slot.
#[allow(dead_code)]
pub(super) fn beside(va: u64, heaps: &[(u64, u64, u32, &str)]) -> Option<String> {
    let mut all = Vec::new();
    for &(from, step, count, what) in heaps {
        if from >> 32 == 0 || from >> 32 != va >> 32 || step == 0 {
            continue;
        }
        all.push(match va.checked_sub(from) {
            None => format!("{:#x} bytes before the heap of {what}", from - va),
            Some(at) if at / step < count.into() => format!("in the heap of {what}, place {}", at / step),
            Some(at) => format!("behind the end of the heap of {what}, as place {} of {count}", at / step),
        });
    }
    (!all.is_empty()).then(|| all.join("; "))
}

#[cfg(test)]
#[test]
fn faults_are_relative_to_the_heap_in_the_same_address_range() {
    let base = 0x1234_0000_1000;
    let heaps = [(base, 32, 64, "views"), (base, 0, 1, "absent")];
    assert_eq!(beside(base - 16, &heaps).unwrap(), "0x10 bytes before the heap of views");
    assert_eq!(beside(base + 45, &heaps).unwrap(), "in the heap of views, place 1");
    assert!(beside(base + 2048, &heaps).unwrap().contains("place 64 of 64"));
    assert!(beside(0, &heaps).is_none() && beside(base + (1 << 32), &heaps).is_none());
}

/// The breadcrumb counter gives the length of the completed prefix. The history
/// after that prefix gives command order, without identifying what caused removal.
fn at(history: &[D3D12_AUTO_BREADCRUMB_OP], names: &[String], done: usize) -> String {
    let Some(&op) = history.get(done) else {
        return "no first unconfirmed command in history".into();
    };
    let mut text = format!("first unconfirmed command [{done}] {}", opcode(op));
    let prior = &history[..done];
    let mut markers = prior.iter().enumerate().filter(|&(_, &op)| op == D3D12_AUTO_BREADCRUMB_OP_SETMARKER);
    if let Some((index, _)) = markers.next_back() {
        let ordinal = markers.count();
        let _ = write!(text, "; prior marker [{index}]");
        if let Some(name) = names.get(ordinal) {
            let _ = write!(text, " {name:?}");
        }
        text.push_str(" (context)");
    } else {
        text.push_str("; prior marker: none");
    }
    let group_start = prior
        .iter()
        .rposition(|&op| matches!(op, D3D12_AUTO_BREADCRUMB_OP_RESOURCEBARRIER | D3D12_AUTO_BREADCRUMB_OP_BARRIER))
        .map_or(0, |index| index + 1);
    if group_start < done {
        let _ = write!(text, "; preceding group [{group_start}, {done})");
    } else {
        text.push_str("; preceding group: empty");
    }
    if let Some(&op) = prior.last() {
        let _ = write!(text, "; last completed command [{}] {}", done - 1, opcode(op));
    } else {
        text.push_str("; last completed command: none");
    }
    if let Some(&op) = history.get(done + 1) {
        let _ = write!(text, "; next command [{}] {}", done + 1, opcode(op));
    }
    // Keep other producers from this batch in the local diagnostic. The
    // closest marker is already printed above and is only context.
    let first = prior[..group_start].iter().filter(|&&op| op == D3D12_AUTO_BREADCRUMB_OP_SETMARKER).count();
    let end = prior.iter().filter(|&&op| op == D3D12_AUTO_BREADCRUMB_OP_SETMARKER).count().saturating_sub(1);
    for (i, name) in names.iter().enumerate().take(end).skip(first.max(end.saturating_sub(9))) {
        let _ = write!(text, "; earlier marker #{i} {name:?}");
    }
    text
}

fn opcode(op: D3D12_AUTO_BREADCRUMB_OP) -> String {
    let name = match op {
        D3D12_AUTO_BREADCRUMB_OP_BARRIER => "enhanced BARRIER",
        D3D12_AUTO_BREADCRUMB_OP_RESOURCEBARRIER => "RESOURCEBARRIER",
        D3D12_AUTO_BREADCRUMB_OP_BUILDRAYTRACINGACCELERATIONSTRUCTURE => "BUILDRAYTRACINGACCELERATIONSTRUCTURE",
        D3D12_AUTO_BREADCRUMB_OP_SETMARKER => "SETMARKER",
        D3D12_AUTO_BREADCRUMB_OP_DISPATCH => "DISPATCH",
        _ => return format!("op {}", op.0),
    };
    format!("op {} ({name})", op.0)
}

#[cfg(test)]
mod tests {
    use super::*;

    const M: D3D12_AUTO_BREADCRUMB_OP = D3D12_AUTO_BREADCRUMB_OP_SETMARKER;
    const D: D3D12_AUTO_BREADCRUMB_OP = D3D12_AUTO_BREADCRUMB_OP_DISPATCH;
    const B: D3D12_AUTO_BREADCRUMB_OP = D3D12_AUTO_BREADCRUMB_OP_BARRIER;
    const R: D3D12_AUTO_BREADCRUMB_OP = D3D12_AUTO_BREADCRUMB_OP_BUILDRAYTRACINGACCELERATIONSTRUCTURE;

    #[test]
    fn enhanced_barrier_and_prior_build_are_distinct() {
        let names = ["earlier".into(), "build X".into(), "later".into()];
        let says = at(&[M, D, B, M, R, B, M, D], &names, 5);
        assert_eq!(
            says,
            "first unconfirmed command [5] op 45 (enhanced BARRIER); prior marker [3] \"build X\" (context); preceding group [3, 5); last completed command [4] op 31 (BUILDRAYTRACINGACCELERATIONSTRUCTURE); next command [6] op 0 (SETMARKER)"
        );
        assert!(at(&[M, R], &names, 1).starts_with("first unconfirmed command [1] op 31 (BUILDRAYTRACINGACCELERATIONSTRUCTURE)"));
        let same_batch = at(&[M, R, M, R, B, M], &names, 4);
        assert!(same_batch.contains("earlier marker #0 \"earlier\"") && !same_batch.contains("later"));
    }

    #[test]
    fn breadcrumb_edges_do_not_invent_context() {
        let names = ["marker".into()];
        assert_eq!(at(&[], &names, 0), "no first unconfirmed command in history");
        assert_eq!(at(&[B], &names, 1), "no first unconfirmed command in history");
        assert_eq!(
            at(&[B], &names, 0),
            "first unconfirmed command [0] op 45 (enhanced BARRIER); prior marker: none; preceding group: empty; last completed command: none"
        );
        let says = at(&[M, D3D12_AUTO_BREADCRUMB_OP_RESOURCEBARRIER, M], &[], 2);
        assert!(says.contains("prior marker [0] (context); preceding group: empty"), "{says}");
        assert!(says.contains("last completed command [1]"), "{says}");
    }
}
