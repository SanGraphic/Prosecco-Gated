//! Private V7.0.9. Native fog gathers with in-place near scattering.
//! Never patch a translation, override or differing layout by its name alone.
use std::sync::{Once,OnceLock};
use std::sync::atomic::{AtomicU32,AtomicU64,Ordering::*};
use std::time::Instant;
include!(concat!(env!("OUT_DIR"), "/air709.rs"));

const OFF:u32=0;
const AUTO:u32=1;
const PREVIEW:u32=2;
const NORMAL:u32=1;
static MIST:AtomicU32=AtomicU32::new(AUTO);
static SUN:AtomicU32=AtomicU32::new(NORMAL);
static WEATHER:AtomicU64=AtomicU64::new(0);
static MESSAGE:AtomicU64=AtomicU64::new(0);
static SEEN:AtomicU32=AtomicU32::new(0);
static RECORDED:AtomicU32=AtomicU32::new(0);
// F10 reads the same control word the recorder uses. A sticky "ever recorded"
// flag cannot distinguish an active pass from one that ran several minutes ago.
static SNAPSHOT:AtomicU64=AtomicU64::new(u64::MAX);

fn elapsed_ms()->u64 {
    static ZERO:OnceLock<Instant>=OnceLock::new();
    ZERO.get_or_init(Instant::now).elapsed().as_millis() as u64
}
fn enabled()->bool {
    static ENABLED:OnceLock<bool>=OnceLock::new();
    *ENABLED.get_or_init(||std::env::var("PROSECCO_AIR_V709").as_deref()!=Ok("0"))
}

pub(super) fn variant(hash:u64,bytes:&[u8])->Option<&'static [u8]> {
    let i=AIR.binary_search_by_key(&hash,|e| e.0).ok()?;
    if !enabled() {return None;}
    let (_,expected,changed)=AIR[i];
    if expected!=bytes {
        static BAD:Once=Once::new();
        BAD.call_once(||tracing::warn!("V709_AIR different input for {hash:016x}, retaining original"));
        return None;
    }
    let bit=1u32<<i;
    if SEEN.fetch_or(bit,Relaxed)==0 {
        tracing::info!("V709_AIR matched original gather {hash:016x}, private volume path available");
    }
    Some(changed)
}

pub(super) fn report() {
    if !enabled(){tracing::info!("V709_AIR original fog programs only");return;}
    let m=match std::env::var("PROSECCO_GROUND_MIST").as_deref(){Ok("0")=>OFF,Ok("preview")=>PREVIEW,_=>AUTO};
    let s=match std::env::var("PROSECCO_SHAFTS_V7").as_deref(){Ok("0")=>OFF,_=>NORMAL};
    MIST.store(m,Relaxed);
    SUN.store(s,Relaxed);
    tracing::info!("V709_AIR initial mist={m} shafts={s} Ctrl+F6 mist / Ctrl+F7 sun");
}

pub(crate) fn weather(second:i32, free:bool) {
    let stamp=if free && (0..86400).contains(&second) {((elapsed_ms()+1)<<17)|second as u64} else {0};
    WEATHER.store(stamp,Release);
}

fn amount(mode:u32,stamp:u64,ms:u64)->u32 {
    if mode==PREVIEW {return 255;}
    if mode!=AUTO || stamp==0 || (ms+1).saturating_sub(stamp>>17)>2500 {return 0;}
    let hour=(stamp & 0x1ffff) as f32 /3600.0;
    // Soft shoulders keep the 08:00 and 19:08 story starts inside a bank.
    // Separate windows leave long periods of clear air. The night window
    // wraps continuously through midnight and uses the scene's own lighting.
    let window = |distance: f32, shoulder: f32, edge: f32| {
        let x = ((edge - distance) / (edge - shoulder)).clamp(0.0, 1.0);
        x*x*(3.0-2.0*x)
    };
    let dawn = window((hour-6.9).abs(), 0.85, 2.65);
    let dusk = window((hour-19.15).abs(), 0.75, 2.45);
    let night = window(hour.min(24.0-hour), 0.25, 1.85) * 0.76;
    let breath = 0.82 + 0.18 * (((ms % 128000) as f32) * std::f32::consts::TAU / 128000.0).sin();
    (218.0 * dawn.max(dusk).max(night) * breath).round() as u32
}
fn word(ms:u64, mist:u32,sun:u32)->u32 {
    if mist==0 && sun==0 {return 0;}
    let phase=(((ms%384000)<<20)/384000) as u32;
    (phase<<12)|((sun&3)<<8)|(mist&255)
}

// All classes recorded for this frame consume the same controls and wind phase.
// No shared locks on the draw path. The first compute call publishes the snapshot.
pub(super) fn control(frame:u64)->u32 {
    let mut old=SNAPSHOT.load(Acquire);
    let key=frame as u32 as u64;
    if old>>32==key {return old as u32;}
    let ms=elapsed_ms();
    let mode = MIST.load(Relaxed);
    let weather = WEATHER.load(Acquire);
    let mist = amount(mode, weather, ms);
    let live = weather != 0 && (ms + 1).saturating_sub(weather >> 17) <= 2500;
    let dust = mode == PREVIEW || (mode == AUTO && live && ms % 52000 < 22000);
    let sun=SUN.load(Relaxed);
    let phase = (((ms % 384000) << 20) / 384000) as u32;
    let val = word(ms, mist, sun) | if dust { (phase << 12) | (1 << 10) } else { 0 };
    loop {
        if old>>32==key {return old as u32;}
        match SNAPSHOT.compare_exchange_weak(old,(key<<32)|u64::from(val),AcqRel,Acquire) {
            Ok(_)=>break,
            Err(was)=>old=was,
        }
    }
    let flags=1 | if mist>0 {2} else {0} | if sun>0 {4} else {0};
    // Record transitions and occasional levels, without per-frame log traffic.
    let was_mist = old != u64::MAX && (old as u32 & 255) != 0;
    if was_mist != (mist != 0) || (mist != 0 && frame % 900 == 0) {
        tracing::info!("V717_MIST frame={frame} control={mist}/255 auto={} sent_to_gather=true", MIST.load(Relaxed) == AUTO);
    }
    if RECORDED.fetch_or(flags,Relaxed)&flags!=flags {
        tracing::info!("V709_AIR gather controls recorded frame={frame} mist={mist} shafts={sun}");
    }
    val
}

pub(crate) fn cycle(mist:bool) {
    step(mist,false);
}
pub(crate) fn step(mist:bool,back:bool) {
    if !enabled(){return;}
    let a=if mist {&MIST} else {&SUN};
    let delta = if back { 2 } else { 1 };
    let _=a.fetch_update(Relaxed,Relaxed,|x|Some((x+delta)%3));
    MESSAGE.store(elapsed_ms()+3300,Release);
    tracing::info!("V709_AIR player set {}",label());
}
fn names(mist:u32,sun:u32)->[&'static str;2] {
    [match mist {AUTO=>"Auto",PREVIEW=>"Preview",_=>"Off"},
     match sun {NORMAL=>"Normal",2=>"Strong",_=>"Off"}]
}
fn label()->String{
    let [m,s]=names(MIST.load(Relaxed),SUN.load(Relaxed));
    if RECORDED.load(Relaxed)==0 {return format!("Mist {m}   Sun {s}   Waiting for air pass");}
    format!("Ground mist  {m}     Sun shafts  {s}")
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Delivery { Disabled, Off, Waiting, FreeRoam, Daylight, Sent }

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct AirStatus {
    pub modes: [&'static str; 2],
    pub delivery: [Delivery; 2],
}

// No readback. "Sent" means that a recent fog command had a nonzero input,
// never that a visible pixel was produced or that a particular scene is sunny.
fn readout(modes:[u32;2], active:bool, snapshot:u64, frame:u32, weather:u64, ms:u64) -> AirStatus {
    use Delivery::*;
    let [mist,sun]=modes;
    let recent=snapshot!=u64::MAX && frame.wrapping_sub((snapshot>>32) as u32)<=3;
    let last=snapshot as u32;
    let mist_state=match mist {
        _ if !active => Disabled,
        OFF => Off,
        AUTO if weather==0 || (ms+1).saturating_sub(weather>>17)>2500 => FreeRoam,
        AUTO if amount(AUTO,weather,ms)==0 => Daylight,
        PREVIEW if recent && last&255==255 => Sent,
        AUTO if recent && (1..255).contains(&(last&255)) => Sent,
        _ => Waiting,
    };
    let sun_state=match sun {
        _ if !active => Disabled,
        OFF => Off,
        _ if recent && (last>>8)&3==sun => Sent,
        _ => Waiting,
    };
    AirStatus { modes:names(mist,sun), delivery:[mist_state,sun_state] }
}

pub(crate) fn status() -> AirStatus {
    readout([MIST.load(Relaxed), SUN.load(Relaxed)], enabled(), SNAPSHOT.load(Relaxed),
        super::frames::now() as u32, WEATHER.load(Acquire), elapsed_ms())
}

pub(crate) fn notice()->Option<String>{
    (MESSAGE.load(Acquire)>elapsed_ms()).then(label)
}

#[cfg(test)]
mod checks {
    use super::*;
    #[test]
    fn air_status_follows_commands_and_weather() {
        use Delivery::*;
        let dawn = (1001_u64 << 17) | 23040;
        let noon = (1001_u64 << 17) | 43200;
        let pass = |m, s| (20_u64 << 32) | u64::from(word(1000, m, s));
        let auto = |snap, time| readout([AUTO, NORMAL], true, snap, 21, time, 1000).delivery;
        assert_eq!(auto(u64::MAX, dawn), [Waiting, Waiting]);
        assert_eq!(auto(pass(0, 1), noon), [Daylight, Sent]);
        assert_eq!(auto(pass(0, 1), 0), [FreeRoam, Sent]);
        assert_eq!(auto(pass(120, 1), dawn), [Sent, Sent]);
        assert_eq!(auto(pass(255, 2), dawn), [Waiting, Waiting]);
        assert_eq!(readout([PREVIEW, 2], true, pass(255, 2), 22, 0, 1000).delivery, [Sent, Sent]);
        assert_eq!(readout([PREVIEW, 2], true, pass(255, 2), 30, 0, 1000).delivery, [Waiting, Waiting]);
        assert_eq!(readout([AUTO, NORMAL], false, pass(120, 1), 21, dawn, 1000).delivery, [Disabled, Disabled]);
        assert_eq!(readout([OFF, OFF], true, pass(120, 1), 21, dawn, 1000).delivery, [Off, Off]);
    }
    #[test]
    fn v709_controls(){
        let dawn=(1001u64<<17)|23040;
        assert!(amount(AUTO,dawn,1000)>95);
        assert_eq!(amount(AUTO,0,1000),0);
        assert_eq!(amount(AUTO,dawn,3501),0);
        assert_eq!(amount(AUTO,(1001<<17)|43200,1000),0);
        assert_eq!(amount(PREVIEW,0,1000),255);
        assert_eq!(amount(OFF,dawn,1000),0);
        for t in [0,1111,383999,384000] {
            for m in [0,128,255] {
                for s in [0,1,2] {
                    let w=word(t,m,s);
                    assert_eq!(w&255,m);
                    assert_eq!((w>>8)&3,s);
                    if m+s==0 {assert_eq!(w,0);}
                }
            }
        }
    }
    #[test]
    fn v717_mist_wraps_at_midnight_and_clears_between_banks() {
        let auto = |s: u64, ms: u64| amount(AUTO, ((ms+1)<<17)|s, ms);
        for ms in [0, 32000, 64000, 96000, 128000] {
            assert!(auto(8*3600, ms) >= 120);
            assert!(auto(19*3600 + 8*60, ms) >= 125);
            assert!(auto(0, ms) > 90);
            assert_eq!(auto(86399, ms), auto(0, ms));
            for h in [3, 11, 12, 16, 22] { assert_eq!(auto(h*3600, ms), 0); }
        }
        let series: Vec<_> = (0..86400).step_by(60).map(|s| auto(s, 0)).collect();
        assert!(series.iter().filter(|&&v| v == 0).count() > 550);
        assert!(series.windows(2).all(|w| w[0].abs_diff(w[1]) <= 4));
        assert_eq!(amount(PREVIEW,0,96000), 255);
        assert_eq!(amount(OFF,0,96000), 0);
    }
    #[test]
    fn v709_shader_table(){
        assert_eq!(AIR.len(),27);
        for (id,base,alt) in AIR {
            assert_eq!(&base[..4],b"DXBC");
            assert_eq!(&alt[..4],b"DXBC");
            assert_ne!(&base[4..20],&alt[4..20]);
            assert_eq!(variant(*id,base),Some(*alt));
            assert!(variant(*id,&base[..base.len()-1]).is_none());
        }
    }
}
