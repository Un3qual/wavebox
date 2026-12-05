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
use objc2_core_foundation::{CFRetained, CFString};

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
    fn MIDIOutputPortCreate(
        client: MidiObject,
        name: *const CFString,
        port: *mut MidiObject,
    ) -> i32;
    fn MIDIGetNumberOfDestinations() -> usize;
    fn MIDIGetDestination(index: usize) -> MidiObject;
    fn MIDISendEventList(port: MidiObject, destination: MidiObject, list: *const EventList) -> i32;
    fn MIDIEventListInit(list: *mut EventList, protocol: u32) -> *mut EventPacket;
    fn MIDIEventListAdd(
        list: *mut EventList,
        capacity: usize,
        packet: *mut EventPacket,
        timestamp: u64,
        count: usize,
        words: *const u32,
    ) -> *mut EventPacket;
    fn MIDIObjectGetStringProperty(
        object: MidiObject,
        name: *const CFString,
        out: *mut *mut CFString,
    ) -> i32;
    fn MIDIGetNumberOfSources() -> usize;
    fn MIDIGetSource(index: usize) -> MidiObject;
    fn MIDIPortConnectSource(port: MidiObject, source: MidiObject, context: *mut c_void) -> i32;
    fn MIDIPortDisconnectSource(port: MidiObject, source: MidiObject) -> i32;
    fn MIDIObjectGetIntegerProperty(
        object: MidiObject,
        name: *const CFString,
        out: *mut i32,
    ) -> i32;

    static kMIDIPropertyDisplayName: *const CFString;
    static kMIDIPropertyOffline: *const CFString;
    static kMIDIPropertyUniqueID: *const CFString;
}

#[derive(Clone, Copy, PartialEq, Eq)]
struct Source {
    endpoint: MidiObject,
    id: i32,
}

#[derive(PartialEq, Eq)]
pub(super) struct SourceInfo {
    pub(super) id: i32,
    pub(super) name: String,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) struct DestinationId {
    endpoint: MidiObject,
    unique_id: i32,
}

#[derive(PartialEq, Eq)]
pub(super) struct Destination {
    pub(super) id: DestinationId,
    pub(super) name: String,
}

pub(super) struct Input {
    client: MidiObject,
    output: MidiObject,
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
            output: 0,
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

    pub(super) fn refresh_sources(&mut self) -> Vec<i32> {
        let mut disconnected = Vec::new();
        // SAFETY: Access is on the app thread. The system supplies object references, and all
        // result slots and property keys are valid for the calls below.
        unsafe {
            let available: Vec<_> = (0..MIDIGetNumberOfSources())
                .filter_map(|index| {
                    let endpoint = MIDIGetSource(index);
                    let id = online_id(endpoint)?;
                    Some(Source { endpoint, id })
                })
                .collect();
            self.sources.retain(|source| {
                if available.contains(source) {
                    true
                } else {
                    MIDIPortDisconnectSource(self.port, source.endpoint);
                    disconnected.push(source.id);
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
        disconnected
    }

    pub(super) fn destinations(&self) -> Vec<Destination> {
        // SAFETY: CoreMIDI enumerates live endpoint handles. Its property getter returns
        // an owned CFString when successful, which CFRetained releases after copying.
        unsafe {
            (0..MIDIGetNumberOfDestinations())
                .filter_map(|index| {
                    let endpoint = MIDIGetDestination(index);
                    let unique_id = online_id(endpoint)?;
                    Some(Destination {
                        id: DestinationId {
                            endpoint,
                            unique_id,
                        },
                        name: display_name(endpoint)
                            .unwrap_or_else(|| format!("MIDI output {unique_id}")),
                    })
                })
                .collect()
        }
    }

    pub(super) fn send_feedback(
        &mut self,
        destination: DestinationId,
        words: &[u32],
    ) -> Result<(), String> {
        if words.is_empty() {
            return Ok(());
        }
        if online_id(destination.endpoint) != Some(destination.unique_id) {
            return Err("MIDI feedback output disconnected".into());
        }

        // SAFETY: CoreMIDI accesses the selected live handle and the stack-backed list
        // only during these calls. There are at most 36 current and 36 previous lights.
        unsafe {
            if self.output == 0 {
                let name = CFString::from_static_str("Wavebox feedback");
                let status = MIDIOutputPortCreate(self.client, &*name, &mut self.output);
                if status != 0 {
                    return Err(format!("Could not open MIDI feedback output ({status})"));
                }
            }
            let mut buffer = [0u32; 128];
            let list = buffer.as_mut_ptr().cast::<EventList>();
            let mut packet = MIDIEventListInit(list, MIDI_1);
            for word in words {
                packet = MIDIEventListAdd(list, size_of_val(&buffer), packet, 0, 1, word);
                if packet.is_null() {
                    return Err("MIDI feedback exceeds its event buffer".into());
                }
            }
            let status = MIDISendEventList(self.output, destination.endpoint, list);
            if status == 0 {
                Ok(())
            } else {
                Err(format!("Could not send MIDI feedback ({status})"))
            }
        }
    }

    pub(super) fn sources(&self) -> Vec<SourceInfo> {
        self.sources
            .iter()
            .map(|source| SourceInfo {
                id: source.id,
                name: display_name(source.endpoint)
                    .unwrap_or_else(|| format!("MIDI input {}", source.id)),
            })
            .collect()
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
            if self.output != 0 {
                MIDIPortDispose(self.output);
            }
            MIDIClientDispose(self.client);
        }
    }
}

fn display_name(endpoint: MidiObject) -> Option<String> {
    let mut name = ptr::null_mut();
    // SAFETY: CoreMIDI validates the endpoint and returns an owned CFString on success.
    unsafe {
        if MIDIObjectGetStringProperty(endpoint, kMIDIPropertyDisplayName, &mut name) == 0 {
            ptr::NonNull::new(name).map(|name| CFRetained::from_raw(name).to_string())
        } else {
            None
        }
    }
}

fn online_id(endpoint: MidiObject) -> Option<i32> {
    if endpoint == 0 {
        return None;
    }
    let mut offline = 0;
    let mut id = 0;
    // SAFETY: These functions validate the opaque CoreMIDI handle. Output slots
    // are valid and the property names are supplied by the framework.
    unsafe {
        if MIDIObjectGetIntegerProperty(endpoint, kMIDIPropertyOffline, &mut offline) == 0
            && offline != 0
        {
            return None;
        }
        (MIDIObjectGetIntegerProperty(endpoint, kMIDIPropertyUniqueID, &mut id) == 0).then_some(id)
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
        fn MIDIDestinationCreateWithProtocol(
            client: MidiObject,
            name: *const CFString,
            protocol: u32,
            destination: *mut MidiObject,
            receive: *mut ReceiveBlock,
        ) -> i32;
        fn MIDIEndpointDispose(endpoint: MidiObject) -> i32;
    }

    #[test]
    #[ignore = "opens and writes only to a disposable virtual CoreMIDI destination"]
    fn feedback_reaches_only_the_selected_virtual_destination() {
        use std::time::Duration;

        let mut input = Input::open().expect("CoreMIDI client");
        let (sender, receiver) = mpsc::sync_channel(4);
        let receive = RcBlock::new(move |list: *const c_void, _: *mut c_void| {
            // SAFETY: The event list is owned by CoreMIDI for this callback.
            unsafe {
                for_each_message(1, list.cast(), |message| {
                    let _ = sender.try_send(message);
                });
            }
        });
        let name = format!("Wavebox feedback test {}", std::process::id());
        let name = CFString::from_str(&name);
        let mut endpoint = 0;
        // SAFETY: The client and CFString are live; CoreMIDI retains the block until disposal.
        let status = unsafe {
            MIDIDestinationCreateWithProtocol(
                input.client,
                &*name,
                MIDI_1,
                &mut endpoint,
                RcBlock::as_ptr(&receive),
            )
        };
        assert_eq!(status, 0);
        let destination = input
            .destinations()
            .into_iter()
            .find(|destination| destination.id.endpoint == endpoint)
            .expect("enumerated disposable virtual destination");
        let words = [0x20903c7f, 0x20b00700];
        input
            .send_feedback(destination.id, &words)
            .expect("send feedback");

        let messages: Vec<_> = (0..words.len())
            .map(|_| {
                receiver
                    .recv_timeout(Duration::from_secs(2))
                    .expect("feedback packet")
            })
            .collect();
        // SAFETY: Only the virtual endpoint created by this test is disposed.
        assert_eq!(unsafe { MIDIEndpointDispose(endpoint) }, 0);
        assert_eq!(messages, decode_packet(1, &words).collect::<Vec<_>>());
        assert!(input.send_feedback(destination.id, &words).is_err());
    }

    #[test]
    fn native_event_list_forwards_messages_from_multiple_packets_in_order() {
        use super::super::model::{Action, InputEvent, Mapper};
        use crate::desktop::performance::Side;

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

        let mut mapper = Mapper::default();
        mapper.learning = Some(Action::ActivePad(Side::C, 2));
        let Some(InputEvent::Learn(binding)) = mapper.receive(received[0]) else {
            panic!("CoreMIDI packet did not learn the active pad");
        };
        mapper.bindings.bind(binding);
        mapper.cancel_inputs(&mut Vec::new());

        let routed: Vec<_> = received
            .into_iter()
            .filter_map(|message| mapper.receive(message))
            .collect();
        let [
            InputEvent::PadPress(Side::C, 2, pressed),
            InputEvent::PadRelease(released),
        ] = routed.as_slice()
        else {
            panic!("Expected one CoreMIDI press and release: {routed:?}");
        };
        assert_eq!(pressed, released);
    }
}
