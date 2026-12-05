use std::{
    ffi::c_void,
    ptr, slice,
    sync::{
        Arc,
        atomic::{AtomicBool, AtomicU64, Ordering},
        mpsc::{self, Receiver, TrySendError},
    },
};

use block2::{Block, RcBlock};
use objc2_core_foundation::CFString;

use super::model::{Message, decode_packet};

const QUEUE_SIZE: usize = 256;
const MIDI_1: u32 = 1;

type MidiObject = u32;
type ReceiveBlock = Block<dyn Fn(*const c_void, *mut c_void)>;

// CoreMIDI uses four-byte packing and a variable number of words per packet.
#[repr(C, packed(4))]
struct EventPacket {
    timestamp: u64,
    word_count: u32,
    words: [u32; 0],
}

#[repr(C)]
struct EventList {
    protocol: u32,
    packet_count: u32,
    packets: [EventPacket; 0],
}

#[link(name = "CoreMIDI", kind = "framework")]
unsafe extern "C" {
    fn MIDIClientCreate(
        name: *const CFString,
        notify: Option<unsafe extern "C" fn(*const c_void, *mut c_void)>,
        context: *mut c_void,
        client: *mut MidiObject,
    ) -> i32;
    fn MIDIClientDispose(client: MidiObject) -> i32;
    fn MIDIInputPortCreateWithProtocol(
        client: MidiObject,
        name: *const CFString,
        protocol: u32,
        port: *mut MidiObject,
        receive: *mut ReceiveBlock,
    ) -> i32;
    fn MIDIPortDispose(port: MidiObject) -> i32;
    fn MIDIGetNumberOfSources() -> usize;
    fn MIDIGetSource(index: usize) -> MidiObject;
    fn MIDIPortConnectSource(port: MidiObject, source: MidiObject, context: *mut c_void) -> i32;
    fn MIDIPortDisconnectSource(port: MidiObject, source: MidiObject) -> i32;
    fn MIDIObjectGetIntegerProperty(
        object: MidiObject,
        name: *const CFString,
        out: *mut i32,
    ) -> i32;

    static kMIDIPropertyOffline: *const CFString;
    static kMIDIPropertyUniqueID: *const CFString;
}

#[derive(Clone, Copy, PartialEq, Eq)]
struct Source {
    endpoint: MidiObject,
    id: i32,
}

pub(super) struct Input {
    client: MidiObject,
    port: MidiObject,
    sources: Vec<Source>,
    active_epoch: Arc<AtomicU64>,
    epoch: u64,
    overflowed: Arc<AtomicBool>,
    messages: Receiver<(u64, Message)>,
}

impl Input {
    pub(super) fn open() -> Result<Self, i32> {
        let name = CFString::from_static_str("Wavebox");
        let mut client = 0;
        // SAFETY: The CFString and output pointer are valid for the call.
        let status = unsafe { MIDIClientCreate(&*name, None, ptr::null_mut(), &mut client) };
        if status != 0 {
            return Err(status);
        }
        let (sender, messages) = mpsc::sync_channel(QUEUE_SIZE);
        let mut input = Self {
            client,
            port: 0,
            sources: Vec::new(),
            active_epoch: Arc::new(AtomicU64::new(0)),
            epoch: 0,
            overflowed: Arc::new(AtomicBool::new(false)),
            messages,
        };
        let active_epoch = input.active_epoch.clone();
        let overflowed = input.overflowed.clone();
        let receive = RcBlock::new(move |packets: *const c_void, source: *mut c_void| {
            let epoch = active_epoch.load(Ordering::Relaxed);
            if epoch == 0 || packets.is_null() {
                return;
            }
            let source = source.addr() as i32;
            // SAFETY: CoreMIDI owns the event list and keeps it valid for this callback.
            unsafe {
                for_each_message(source, packets.cast(), |message| {
                    if let Err(TrySendError::Full(_)) = sender.try_send((epoch, message)) {
                        overflowed.store(true, Ordering::Relaxed);
                    }
                })
            };
        });
        // SAFETY: The client is live and CoreMIDI copies the receive block for use by the port.
        // The block captures only thread-safe state and does no blocking work.
        let status = unsafe {
            MIDIInputPortCreateWithProtocol(
                client,
                &*name,
                MIDI_1,
                &mut input.port,
                RcBlock::as_ptr(&receive),
            )
        };
        if status == 0 { Ok(input) } else { Err(status) }
    }

    pub(super) fn active(&mut self, enabled: bool) {
        if enabled == (self.active_epoch.load(Ordering::Relaxed) != 0) {
            return;
        }
        if enabled {
            self.epoch = self.epoch.wrapping_add(1).max(1);
        }
        self.active_epoch
            .store(if enabled { self.epoch } else { 0 }, Ordering::Relaxed);
    }

    pub(super) fn refresh_sources(&mut self) {
        // SAFETY: Access is on the app thread. The system supplies object references, and all
        // result slots and property keys are valid for the calls below.
        unsafe {
            let available: Vec<_> = (0..MIDIGetNumberOfSources())
                .filter_map(|index| {
                    let endpoint = MIDIGetSource(index);
                    let mut offline = 0;
                    let mut id = 0;
                    if endpoint == 0
                        || (MIDIObjectGetIntegerProperty(
                            endpoint,
                            kMIDIPropertyOffline,
                            &mut offline,
                        ) == 0
                            && offline != 0)
                        || MIDIObjectGetIntegerProperty(endpoint, kMIDIPropertyUniqueID, &mut id)
                            != 0
                    {
                        return None;
                    }
                    Some(Source { endpoint, id })
                })
                .collect();
            self.sources.retain(|source| {
                if available.contains(source) {
                    true
                } else {
                    MIDIPortDisconnectSource(self.port, source.endpoint);
                    false
                }
            });
            for source in available {
                if self.sources.contains(&source) {
                    continue;
                }
                // CoreMIDI returns this opaque value to the receive block; it is never dereferenced.
                let context = ptr::without_provenance_mut::<c_void>(source.id as usize);
                if MIDIPortConnectSource(self.port, source.endpoint, context) == 0 {
                    self.sources.push(source);
                }
            }
        }
    }

    pub(super) fn source_count(&self) -> usize {
        self.sources.len()
    }

    pub(super) fn has_source(&self, id: i32) -> bool {
        self.sources.iter().any(|source| source.id == id)
    }

    pub(super) fn overflowed(&self) -> bool {
        self.overflowed.swap(false, Ordering::Relaxed)
    }

    pub(super) fn messages(&self) -> impl Iterator<Item = Message> + '_ {
        let epoch = self.active_epoch.load(Ordering::Relaxed);
        self.messages
            .try_iter()
            .take(QUEUE_SIZE)
            .filter_map(move |(sent, message)| {
                (sent == epoch && self.has_source(message.source())).then_some(message)
            })
    }
}

impl Drop for Input {
    fn drop(&mut self) {
        // SAFETY: These handles belong to this input. Disposal releases CoreMIDI's block.
        unsafe {
            if self.port != 0 {
                MIDIPortDispose(self.port);
            }
            MIDIClientDispose(self.client);
        }
    }
}

unsafe fn for_each_message(source: i32, list: *const EventList, mut receive: impl FnMut(Message)) {
    // SAFETY: CoreMIDI provides a list with the declared number of streamed, packed packets.
    // Each packet's unsigned-word array starts at offset 12 and has word_count valid words.
    unsafe {
        if (*list).protocol != MIDI_1 {
            return;
        }
        let mut packet = ptr::addr_of!((*list).packets).cast::<EventPacket>();
        for _ in 0..(*list).packet_count {
            let count = (*packet).word_count as usize;
            let words = ptr::addr_of!((*packet).words).cast::<u32>();
            for message in decode_packet(source, slice::from_raw_parts(words, count)) {
                receive(message);
            }
            packet = words.add(count).cast();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    unsafe extern "C" {
        fn MIDIEventListInit(list: *mut EventList, protocol: u32) -> *mut EventPacket;
        fn MIDIEventListAdd(
            list: *mut EventList,
            capacity: usize,
            packet: *mut EventPacket,
            timestamp: u64,
            count: usize,
            words: *const u32,
        ) -> *mut EventPacket;
    }

    #[test]
    fn native_event_list_forwards_messages_from_multiple_packets_in_order() {
        let mut buffer = [0u32; 64];
        let list = buffer.as_mut_ptr().cast::<EventList>();
        let words = [0x20903c7f, 0x20803c40, 0x21b26740];
        let source = -1234;
        let mut received = Vec::new();

        // SAFETY: The aligned buffer is sized for the event list, and each event is one UMP word.
        unsafe {
            let mut packet = MIDIEventListInit(list, MIDI_1);
            for (index, word) in words.iter().enumerate() {
                packet = MIDIEventListAdd(
                    list,
                    size_of_val(&buffer),
                    packet,
                    index as u64 + 1,
                    1,
                    word,
                );
                assert!(!packet.is_null());
            }
            assert_eq!((*list).packet_count, 3);
            for_each_message(source, list, |message| received.push(message));
        }

        assert_eq!(received, decode_packet(source, &words).collect::<Vec<_>>());
    }
}
