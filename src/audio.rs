//! Core Audio: list devices and processes, and route one app's audio through a gain stage.
//!
//! Per-app control works like this: a process tap captures the app's audio and mutes the
//! original, a private aggregate device joins that tap with an output device, and our IOProc
//! copies tap -> output multiplied by the app's gain.

use std::ffi::{c_void, CStr};
use std::mem::size_of;
use std::ptr::{null, NonNull};
use std::sync::atomic::{AtomicU32, Ordering};

use objc2::rc::Retained;
use objc2::runtime::AnyObject;
use objc2::AnyThread;
use objc2_core_audio::*;
use objc2_core_audio_types::{AudioBufferList, AudioTimeStamp};
use objc2_core_foundation::{CFDictionary, CFRetained, CFString};
use objc2_foundation::{NSArray, NSDictionary, NSNumber, NSString};

const AGG_UID_PREFIX: &str = "dev.local.sounddeck.agg";

fn addr(selector: u32, scope: u32) -> AudioObjectPropertyAddress {
    AudioObjectPropertyAddress {
        mSelector: selector,
        mScope: scope,
        mElement: kAudioObjectPropertyElementMain,
    }
}

fn get<T: Copy + Default>(obj: AudioObjectID, selector: u32) -> Option<T> {
    let mut a = addr(selector, kAudioObjectPropertyScopeGlobal);
    let mut value = T::default();
    let mut size = size_of::<T>() as u32;
    let status = unsafe {
        AudioObjectGetPropertyData(
            obj,
            NonNull::from(&mut a),
            0,
            null(),
            NonNull::from(&mut size),
            NonNull::from(&mut value).cast(),
        )
    };
    (status == 0).then_some(value)
}

fn get_list(obj: AudioObjectID, selector: u32, scope: u32) -> Vec<AudioObjectID> {
    let mut a = addr(selector, scope);
    let mut size = 0u32;
    let status = unsafe {
        AudioObjectGetPropertyDataSize(obj, NonNull::from(&mut a), 0, null(), NonNull::from(&mut size))
    };
    if status != 0 || size == 0 {
        return Vec::new();
    }
    let mut list = vec![0 as AudioObjectID; size as usize / size_of::<AudioObjectID>()];
    let status = unsafe {
        AudioObjectGetPropertyData(
            obj,
            NonNull::from(&mut a),
            0,
            null(),
            NonNull::from(&mut size),
            NonNull::new(list.as_mut_ptr()).unwrap().cast(),
        )
    };
    if status != 0 {
        return Vec::new();
    }
    list.truncate(size as usize / size_of::<AudioObjectID>());
    list
}

fn get_string(obj: AudioObjectID, selector: u32) -> Option<String> {
    let raw: usize = get(obj, selector)?;
    let ptr = NonNull::new(raw as *mut CFString)?;
    // The HAL returns CFStrings at +1.
    Some(unsafe { CFRetained::from_raw(ptr) }.to_string())
}

pub struct Device {
    pub id: AudioObjectID,
    pub name: String,
}

/// Output-capable devices, excluding our own aggregates.
pub fn output_devices() -> Vec<Device> {
    get_list(kAudioObjectSystemObject as u32, kAudioHardwarePropertyDevices, kAudioObjectPropertyScopeGlobal)
        .into_iter()
        .filter(|&id| !get_list(id, kAudioDevicePropertyStreams, kAudioObjectPropertyScopeOutput).is_empty())
        .filter_map(|id| {
            let uid = get_string(id, kAudioDevicePropertyDeviceUID)?;
            let name = get_string(id, kAudioObjectPropertyName).unwrap_or_else(|| uid.clone());
            (!uid.starts_with(AGG_UID_PREFIX)).then_some(Device { id, name })
        })
        .collect()
}

pub fn default_output() -> AudioObjectID {
    get(kAudioObjectSystemObject as u32, kAudioHardwarePropertyDefaultOutputDevice).unwrap_or(0)
}

pub fn set_default_output(mut id: AudioObjectID) {
    let mut a = addr(kAudioHardwarePropertyDefaultOutputDevice, kAudioObjectPropertyScopeGlobal);
    unsafe {
        AudioObjectSetPropertyData(
            kAudioObjectSystemObject as u32,
            NonNull::from(&mut a),
            0,
            null(),
            size_of::<AudioObjectID>() as u32,
            NonNull::from(&mut id).cast(),
        );
    }
}

pub struct Process {
    pub id: AudioObjectID,
    pub pid: i32,
    pub bundle_id: String,
    pub playing: bool,
}

/// Every process the audio server knows about, other than this one.
pub fn processes() -> Vec<Process> {
    let own_pid = std::process::id() as i32;
    get_list(kAudioObjectSystemObject as u32, kAudioHardwarePropertyProcessObjectList, kAudioObjectPropertyScopeGlobal)
        .into_iter()
        .filter_map(|id| {
            let pid = get::<i32>(id, kAudioProcessPropertyPID)?;
            let bundle_id = get_string(id, kAudioProcessPropertyBundleID).unwrap_or_default();
            let playing = get::<u32>(id, kAudioProcessPropertyIsRunningOutput) == Some(1);
            (pid != own_pid).then_some(Process { id, pid, bundle_id, playing })
        })
        .collect()
}

/// One app's audio routed through our gain stage. Dropping it restores the app's normal output.
pub struct Route {
    tap: AudioObjectID,
    agg: AudioObjectID,
    proc_id: AudioDeviceIOProcID,
    // Boxed so the address handed to the IOProc stays stable.
    gain: Box<AtomicU32>,
}

impl Route {
    /// `device` 0 means the current system default output.
    pub fn new(processes: &[AudioObjectID], device: AudioObjectID, gain: f32) -> Result<Route, String> {
        let device = if device == 0 { default_output() } else { device };
        let device_uid = get_string(device, kAudioDevicePropertyDeviceUID).ok_or("output device not found")?;

        let desc = unsafe {
            let ids: Vec<Retained<NSNumber>> = processes.iter().map(|&p| NSNumber::new_u32(p)).collect();
            let desc = CATapDescription::initStereoMixdownOfProcesses(
                CATapDescription::alloc(),
                &NSArray::from_retained_slice(&ids),
            );
            desc.setPrivate(true);
            desc.setMuteBehavior(CATapMuteBehavior::MutedWhenTapped);
            desc
        };
        let tap_uid = unsafe { desc.UUID().UUIDString() };

        let mut route = Route { tap: 0, agg: 0, proc_id: None, gain: Box::new(AtomicU32::new(gain.to_bits())) };
        check(unsafe { AudioHardwareCreateProcessTap(Some(&desc), &mut route.tap) }, "create tap")?;

        let sub_device = dict(&[(kAudioSubDeviceUIDKey, any(NSString::from_str(&device_uid)))]);
        let sub_tap = dict(&[
            (kAudioSubTapUIDKey, any(tap_uid.clone())),
            (kAudioSubTapDriftCompensationKey, any(NSNumber::new_bool(true))),
        ]);
        let agg_uid = format!("{AGG_UID_PREFIX}.{tap_uid}");
        let agg_desc = dict(&[
            (kAudioAggregateDeviceUIDKey, any(NSString::from_str(&agg_uid))),
            (kAudioAggregateDeviceNameKey, any(NSString::from_str("SoundDeck"))),
            (kAudioAggregateDeviceMainSubDeviceKey, any(NSString::from_str(&device_uid))),
            (kAudioAggregateDeviceIsPrivateKey, any(NSNumber::new_bool(true))),
            (kAudioAggregateDeviceTapAutoStartKey, any(NSNumber::new_bool(true))),
            (kAudioAggregateDeviceSubDeviceListKey, any(NSArray::from_retained_slice(&[sub_device]))),
            (kAudioAggregateDeviceTapListKey, any(NSArray::from_retained_slice(&[sub_tap]))),
        ]);
        // NSDictionary is toll-free bridged to CFDictionary.
        let cf: &CFDictionary = unsafe { &*(Retained::as_ptr(&agg_desc) as *const CFDictionary) };
        check(unsafe { AudioHardwareCreateAggregateDevice(cf, NonNull::from(&mut route.agg)) }, "create aggregate device")?;

        let gain_ptr = &*route.gain as *const AtomicU32 as *mut c_void;
        check(
            unsafe { AudioDeviceCreateIOProcID(route.agg, Some(io_proc), gain_ptr, NonNull::from(&mut route.proc_id)) },
            "create IO proc",
        )?;
        check(unsafe { AudioDeviceStart(route.agg, route.proc_id) }, "start device")?;
        Ok(route)
    }

    pub fn set_gain(&self, gain: f32) {
        self.gain.store(gain.to_bits(), Ordering::Relaxed);
    }
}

impl Drop for Route {
    fn drop(&mut self) {
        unsafe {
            if self.proc_id.is_some() {
                AudioDeviceStop(self.agg, self.proc_id);
                AudioDeviceDestroyIOProcID(self.agg, self.proc_id);
            }
            if self.agg != 0 {
                AudioHardwareDestroyAggregateDevice(self.agg);
            }
            if self.tap != 0 {
                AudioHardwareDestroyProcessTap(self.tap);
            }
        }
    }
}

fn any<T: objc2::ClassType + 'static>(obj: Retained<T>) -> Retained<AnyObject> {
    obj.into()
}

fn dict(pairs: &[(&CStr, Retained<AnyObject>)]) -> Retained<NSDictionary<NSString, AnyObject>> {
    let keys: Vec<Retained<NSString>> = pairs.iter().map(|(k, _)| NSString::from_str(k.to_str().unwrap())).collect();
    let key_refs: Vec<&NSString> = keys.iter().map(|k| &**k).collect();
    let values: Vec<Retained<AnyObject>> = pairs.iter().map(|(_, v)| v.clone()).collect();
    NSDictionary::from_retained_objects(&key_refs, &values)
}

fn check(status: i32, what: &str) -> Result<(), String> {
    if status == 0 {
        return Ok(());
    }
    let code = status.to_be_bytes();
    let text = if code.iter().all(|b| b.is_ascii_graphic()) {
        String::from_utf8_lossy(&code).into_owned()
    } else {
        status.to_string()
    };
    Err(format!("{what} failed ({text})"))
}

unsafe extern "C-unwind" fn io_proc(
    _device: AudioObjectID,
    _now: NonNull<AudioTimeStamp>,
    input: NonNull<AudioBufferList>,
    _input_time: NonNull<AudioTimeStamp>,
    output: NonNull<AudioBufferList>,
    _output_time: NonNull<AudioTimeStamp>,
    client: *mut c_void,
) -> i32 {
    let gain = f32::from_bits(unsafe { &*(client as *const AtomicU32) }.load(Ordering::Relaxed));
    let (input, output) = unsafe { (input.as_ref(), output.as_ref()) };
    // shortcut: assumes the tap is the last input stream (true when the output device has no inputs);
    // check kAudioAggregateDevicePropertySubTapList ordering if a headset with a mic misbehaves.
    let Some((src, src_ch)) = input.mNumberBuffers.checked_sub(1).and_then(|last| unsafe { samples(input, last) }) else {
        return 0;
    };
    let mut first_ch = 0;
    for i in 0..output.mNumberBuffers {
        if let Some((dst, dst_ch)) = unsafe { samples(output, i) } {
            mix(src, src_ch, dst, dst_ch, first_ch, gain);
            first_ch += dst_ch;
        }
    }
    0
}

/// Float32 samples and channel count of buffer `i`. Runs on the audio thread, so no allocation.
unsafe fn samples<'a>(list: &AudioBufferList, i: u32) -> Option<(&'a mut [f32], usize)> {
    let b = unsafe { &*list.mBuffers.as_ptr().add(i as usize) };
    let data = NonNull::new(b.mData as *mut f32)?;
    let len = b.mDataByteSize as usize / size_of::<f32>();
    Some((unsafe { std::slice::from_raw_parts_mut(data.as_ptr(), len) }, b.mNumberChannels.max(1) as usize))
}

/// Copies interleaved `src` into interleaved `dst`. `dst` channel c takes source channel
/// (first_ch + c) % src_ch, so stereo feeds both mono-per-buffer and multichannel outputs.
fn mix(src: &[f32], src_ch: usize, dst: &mut [f32], dst_ch: usize, first_ch: usize, gain: f32) {
    let frames = (src.len() / src_ch).min(dst.len() / dst_ch);
    for f in 0..frames {
        for c in 0..dst_ch {
            dst[f * dst_ch + c] = src[f * src_ch + (first_ch + c) % src_ch] * gain;
        }
    }
    dst[frames * dst_ch..].fill(0.0);
}

#[cfg(test)]
mod tests {
    use super::mix;

    #[test]
    fn stereo_to_stereo_applies_gain() {
        let mut out = [9.0; 4];
        mix(&[1.0, 2.0, 3.0, 4.0], 2, &mut out, 2, 0, 0.5);
        assert_eq!(out, [0.5, 1.0, 1.5, 2.0]);
    }

    #[test]
    fn stereo_to_split_mono_buffers() {
        let (mut left, mut right) = ([0.0; 2], [0.0; 2]);
        mix(&[1.0, 2.0, 3.0, 4.0], 2, &mut left, 1, 0, 1.0);
        mix(&[1.0, 2.0, 3.0, 4.0], 2, &mut right, 1, 1, 1.0);
        assert_eq!((left, right), ([1.0, 3.0], [2.0, 4.0]));
    }

    #[test]
    fn short_input_zeroes_the_rest() {
        let mut out = [9.0; 4];
        mix(&[1.0, 2.0], 2, &mut out, 2, 0, 1.0);
        assert_eq!(out, [1.0, 2.0, 0.0, 0.0]);
    }
}
