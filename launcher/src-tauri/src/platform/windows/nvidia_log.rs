//! Whether Windows' System log holds an entry of NVIDIA's driver from around
//! a crash. Read only, and only the driver's own entries: of each just its
//! event number is asked for, never its text, the PC's name or an account.
//! The log is open to every user, so nothing here needs an administrator.

use std::time::{Duration, Instant};

use windows::Win32::Foundation::ERROR_NO_MORE_ITEMS;
use windows::Win32::System::EventLog::{
    EVT_HANDLE, EVT_VARIANT, EVT_VARIANT_TYPE_MASK, EvtClose, EvtCreateRenderContext, EvtNext, EvtQuery,
    EvtQueryChannelPath, EvtQueryForwardDirection, EvtQueryReverseDirection, EvtRender, EvtRenderContextValues,
    EvtRenderEventValues, EvtVarTypeUInt16,
};
use windows::core::{HSTRING, Result, w};

/// More entries than this say nothing new: a hang can repeat one for minutes.
const MOST: usize = 200;

struct Handle(EVT_HANDLE);

impl Drop for Handle {
    fn drop(&mut self) {
        // SAFETY: a handle this module opened, closed once.
        let _ = unsafe { EvtClose(self.0) };
    }
}

/// Seconds since 1970 as the log's queries write a time (UTC).
fn utc(secs: u64) -> String {
    let (days, rest) = (secs / 86_400, secs % 86_400);
    // Years counted from March, in eras of 400 (H. Hinnant, days to civil).
    let z = days + 719_468;
    let (era, doe) = (z / 146_097, z % 146_097);
    let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = era * 400 + yoe + u64::from(month <= 2);
    format!(
        "{year:04}-{month:02}-{day:02}T{:02}:{:02}:{:02}.000Z",
        rest / 3_600, rest / 60 % 60, rest % 60
    )
}

/// NVIDIA's kernel driver writes under this name, on every version of Windows.
fn entries(from: u64, to: u64) -> String {
    format!(
        "*[System[Provider[@Name='nvlddmkm'] and TimeCreated[@SystemTime>='{}' and @SystemTime<='{}']]]",
        utc(from), utc(to)
    )
}

fn anything_until(at: u64) -> String {
    format!("*[System[TimeCreated[@SystemTime<='{}']]]", utc(at))
}

fn query(text: &str, newest_first: bool) -> Result<Handle> {
    let order = if newest_first { EvtQueryReverseDirection } else { EvtQueryForwardDirection };
    // SAFETY: terminated strings that outlive the call, on this PC's own log.
    unsafe { EvtQuery(None, w!("System"), &HSTRING::from(text), EvtQueryChannelPath.0 | order.0) }.map(Handle)
}

fn next(results: &Handle, until: Instant) -> Result<Option<Handle>> {
    let left = until.saturating_duration_since(Instant::now()).as_millis() as u32;
    let (mut event, mut count) = ([0isize], 0u32);
    // SAFETY: room for one handle and a count, both live through the call.
    match unsafe { EvtNext(results.0, &mut event, left, 0, &mut count) } {
        Ok(()) if count == 1 => Ok(Some(Handle(EVT_HANDLE(event[0])))),
        Ok(()) => Ok(None),
        Err(error) if error.code() == ERROR_NO_MORE_ITEMS.to_hresult() => Ok(None),
        Err(error) => Err(error),
    }
}

fn number(context: &Handle, event: &Handle) -> Result<Option<u16>> {
    let mut value = EVT_VARIANT::default();
    let (mut used, mut count) = (0u32, 0u32);
    // SAFETY: the context names one plain number, so one variant holds the
    // whole answer; a longer one fails instead of being written.
    unsafe {
        EvtRender(
            Some(context.0), event.0, EvtRenderEventValues.0, size_of::<EVT_VARIANT>() as u32,
            Some((&raw mut value).cast()), &mut used, &mut count,
        )?;
    }
    let plain = count == 1 && value.Type & EVT_VARIANT_TYPE_MASK == EvtVarTypeUInt16.0 as u32;
    // SAFETY: the type just checked says which member was written.
    Ok(plain.then(|| unsafe { value.Anonymous.UInt16Val }))
}

/// The event numbers NVIDIA's driver logged between two times (seconds since
/// 1970), newest first. `None`: the log no longer reaches back that far, so
/// finding nothing would mean nothing.
pub(crate) fn nvidia_events(from: u64, to: u64, patience: Duration) -> Result<Option<Vec<u16>>> {
    let until = Instant::now() + patience;
    let found = query(&entries(from, to), true)?;
    // SAFETY: a constant, terminated path.
    let context = Handle(unsafe {
        EvtCreateRenderContext(Some(&[w!("Event/System/EventID")]), EvtRenderContextValues.0)
    }?);
    let mut numbers = Vec::new();
    while numbers.len() < MOST
        && let Some(event) = next(&found, until)?
    {
        // An entry whose number can't be told is still an entry.
        numbers.push(number(&context, &event)?.unwrap_or_default());
    }
    if numbers.is_empty() && next(&query(&anything_until(from), false)?, until)?.is_none() {
        return Ok(None);
    }
    Ok(Some(numbers))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn times_are_written_as_the_log_writes_them() {
        for (secs, text) in [
            (0, "1970-01-01T00:00:00.000Z"),
            (951_782_399, "2000-02-28T23:59:59.000Z"),
            (951_782_400, "2000-02-29T00:00:00.000Z"),
            (1_798_675_199, "2026-12-30T23:59:59.000Z"),
            (1_798_761_600, "2027-01-01T00:00:00.000Z"),
        ] {
            assert_eq!(utc(secs), text);
        }
    }

    #[test]
    fn only_nvidias_entries_of_that_time_are_asked_for() {
        assert_eq!(
            entries(951_782_399, 951_782_400),
            "*[System[Provider[@Name='nvlddmkm'] and TimeCreated[@SystemTime>='2000-02-28T23:59:59.000Z' \
             and @SystemTime<='2000-02-29T00:00:00.000Z']]]"
        );
    }

    /// The real log: Windows accepts both queries, and a time before any log
    /// is "can't tell", not "nothing".
    #[test]
    fn windows_takes_the_queries() {
        let patience = Duration::from_secs(30);
        let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_secs();
        nvidia_events(now - 120, now, patience).unwrap();
        assert_eq!(nvidia_events(0, 60, patience).unwrap(), None);
    }
}
