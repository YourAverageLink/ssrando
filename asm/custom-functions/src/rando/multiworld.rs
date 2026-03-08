use core::{fmt::Write, str::from_utf8};

use crate::{
    game::{
        actor::ActorBase__kill,
        actor_reference::ActorReference,
        events::EventManager,
        file_manager,
        item::Item,
        minigame,
        player::{self, ActorLink},
        reloader,
    },
    println,
    rando::{
        custom_actor::{spawn_archi_item_give, BaseActor},
        give_item_with_type,
        item_arc_loader::ItemArcLoader,
    },
    utils::console::Console,
};

// Contains info the AP client needs to know whether it can
// send certain requests to the game
#[repr(C)]
pub struct APStatusReport {
    stage_name:         [u8; 16],
    last_received_item: u16,
    link_exists:        bool,
    is_on_title_screen: bool,
    is_dead:            bool,
    is_out_of_stamina:  bool,
}

impl APStatusReport {
    pub fn new() -> Self {
        let spawn_slave = reloader::get_spawn_slave();
        unsafe {
            let mut stage_name = [0u8; 16];
            stage_name.copy_from_slice(&spawn_slave.name[0..16]);
            let link = player::as_ref();
            Self {
                stage_name,
                last_received_item: ARCHIPELAGO_EXPECTED_INDEX,
                link_exists: link.is_some(),
                is_on_title_screen: TITLE_LOADER_ADDR != 0,
                is_dead: file_manager::get_current_health() == 0,
                is_out_of_stamina: match link {
                    Some(p) => p.stamina_amount == 0,
                    None => false,
                },
            }
        }
    }
}

pub fn is_on_title_screen() -> bool {
    (unsafe { TITLE_LOADER_ADDR }) != 0
}

pub fn deplete_stamina() -> bool {
    if let Some(link) = player::as_mut() {
        link.field_0x43dc = 0x7F;
        link.field_0x4379 = 0x1E;
        link.field_0x437a = 0x19;
        link.stamina_amount = 0;
        return true;
    }

    false
}

pub fn kill_link() -> bool {
    if player::as_ref().is_some()
        && minigame::SpecialMinigameState::is_current(minigame::SpecialMinigameState::StateNone)
    {
        file_manager::set_current_health(0);
        return true;
    }

    false
}

#[link_section = "data"]
#[no_mangle]
pub static mut ARCHIPELAGO_TEXT_BUFFER: [u8; 0x400] = [0; 0x400];

#[link_section = "data"]
#[no_mangle]
pub static mut ARCHIPELAGO_SLOT_NAME: [u8; 0x10] = [0; 0x10];

const AP_ITEM_BUFFER_SIZE: usize = 14;

extern "C" {
    static TITLE_LOADER_ADDR: u32;
    static mut ARCHIPELAGO_ITEM_SLOTS: [u8; AP_ITEM_BUFFER_SIZE]; // ring buffer
    static mut ARCHIPELAGO_EXPECTED_INDEX: u16;
    static FRAME_COUNT: u32;
}

#[no_mangle]
static mut CURR_ITEM_SLOT: usize = 0;

const EMPTY_SLOT: u8 = 0x00;

pub fn can_receive_items(link: &ActorLink) -> bool {
    if EventManager::is_in_event() {
        return false;
    }

    match link.state & 0x00FFFFFF {
        0 | 0x5A2C88 | 0x5A328C | 0xB4F450 | 0x5A31AC | 0x5A336C | 0x9796BC => {
            return false;
        },
        _ => {},
    }

    match link.current_action {
        0..=13 | 0x78 => {},
        _ => {
            return false;
        },
    }

    minigame::SpecialMinigameState::StateNone.is_current()
}

pub fn try_place_item(item_id: u8, expected_index: u16) -> bool {
    if expected_index != unsafe { ARCHIPELAGO_EXPECTED_INDEX } {
        return false;
    }

    for i in 0..AP_ITEM_BUFFER_SIZE {
        unsafe {
            if ARCHIPELAGO_ITEM_SLOTS[i] == EMPTY_SLOT {
                ARCHIPELAGO_ITEM_SLOTS[i] = item_id;
                ARCHIPELAGO_EXPECTED_INDEX += 1;
                return true;
            }
        }
    }

    false
}

#[no_mangle]
pub fn give_ap_rs() {
    // don't give multiple items at once
    if is_giving_archipelago_item() {
        return;
    }
    if let Some(link) = player::as_ref() {
        // don't give items on the title screen!!
        if is_on_title_screen() {
            return;
        }
        let item_id = unsafe { ARCHIPELAGO_ITEM_SLOTS[CURR_ITEM_SLOT] };
        if item_id == EMPTY_SLOT {
            // switch to next item in the ring buffer, try next frame
            unsafe {
                CURR_ITEM_SLOT += 1;
                if CURR_ITEM_SLOT == AP_ITEM_BUFFER_SIZE {
                    CURR_ITEM_SLOT = 0;
                }
            }
            return;
        }
        if can_receive_items(link) {
            spawn_archi_item_give(unsafe { CURR_ITEM_SLOT } as u8);
        }
    }
}

pub fn can_remove_textbox(item_id: u16) -> bool {
    match item_id {
        2..=4 // Rupees
        | 6 // Heart
        | 32..=34 // more rupees
        | 40 // 5 bombs
        | 41 // 10 bombs
        | 60 // 10 deku seeds
        | 63 // semi rare treasure
        | 64 // rare treasure
        // a bunch of treasures
        | 165
        | 171
        | 173
        | 175
        | 176 => true,
        _ => false,
    }
}

pub struct ArchipelagoItemGiver {
    item_ref:              ActorReference<Item>,
    slot:                  u8,
    item_id:               u16,
    force_textbox:         bool,
    arc_loader:            ItemArcLoader,
    is_give_success:       bool,
    item_event_kill_delay: u16,
}

impl ArchipelagoItemGiver {
    pub fn new(slot: u8) -> Self {
        unsafe {
            // only one of these can exist at a time
            IS_GIVING_ARCHIPELAGO_ITEM = true;
        }
        let item_id = unsafe { ARCHIPELAGO_ITEM_SLOTS[slot as usize] } as u16;
        Self {
            item_ref:              ActorReference::new(),
            slot:                  slot,
            item_id:               item_id,
            force_textbox:         !can_remove_textbox(item_id),
            arc_loader:            ItemArcLoader::for_item(item_id),
            is_give_success:       false,
            item_event_kill_delay: 0,
        }
    }

    pub fn update(&mut self, base_actor: &mut BaseActor) {
        // when the ref is set, check if in presenting state
        if let Some(item) = self.item_ref.get() {
            // yes: item is in event state, which means giving state
            if (unsafe { item.as_ref() }.actor_event_flags & 1) != 0 {
                self.is_give_success = true;
            } else if EventManager::is_in_event() {
                // when in any other event, kill the item
                // we try again later after the event is done
                // this prevents this item being "given" by some npc event
                self.item_event_kill_delay = self.item_event_kill_delay.wrapping_add(1);
                println!(
                    "killing item due to event ({}/5)!!!",
                    self.item_event_kill_delay
                );
                // we can't kill the item on the first frame after spawning it
                // due to link dereferencing a null pointer in that case
                if self.item_event_kill_delay >= 5 {
                    unsafe {
                        ActorBase__kill(item.cast().as_ptr());
                    }
                    self.item_event_kill_delay = 0;
                }
            }
        } else {
            // if giving the item succeeded and it despawned, we're done
            if self.is_give_success {
                // mark item as given
                unsafe {
                    ARCHIPELAGO_ITEM_SLOTS[self.slot as usize] = EMPTY_SLOT;
                }
                base_actor.kill();
                return;
            }
            // maybe the item despawned without success
            // or we haven't given the item at all yet
            // make sure arc is loaded
            if self.arc_loader.is_loaded() {
                if unsafe { player::get_ptr().as_ref().is_some_and(can_receive_items) } {
                    // println!("archi spawning {}", self.item_id);
                    let subtype = if self.force_textbox {
                        5
                    } else {
                        // giving without textbox should always succeed
                        self.is_give_success = true;
                        4
                    };
                    let item_actor = give_item_with_type(self.item_id, subtype);
                    self.item_ref.link(item_actor);
                }
            }
        }
    }

    pub fn destroy(&mut self) {
        unsafe {
            IS_GIVING_ARCHIPELAGO_ITEM = false;
        }
    }
}

static mut IS_GIVING_ARCHIPELAGO_ITEM: bool = false;

pub fn is_giving_archipelago_item() -> bool {
    unsafe { IS_GIVING_ARCHIPELAGO_ITEM }
}

#[no_mangle]
pub fn print_client_text() {
    let text_cstr = unsafe { ARCHIPELAGO_TEXT_BUFFER };
    let mut last_char = 0;
    if text_cstr[0] != 0 {
        let mut top_height = 438f32;
        match from_utf8(&text_cstr) {
            Ok(text) => {
                for char in text_cstr.iter() {
                    // We want to move the text box up for each newline so it's bottom-justified
                    // Ignore if last character was 0x02, as that means it's part of a tag
                    // processor control sequence
                    if *char == b'\n' && last_char != 0x02 {
                        top_height -= 14f32;
                    }
                    last_char = *char;
                }

                let mut console = Console::with_pos(0f32, top_height);
                console.set_bg_color(0x00000055);
                console.set_font_color(0xFFFFFFFF);
                console.set_font_size(0.4f32);
                let _ = console.write_str(text);
                console.draw(false);
            },
            Err(_) => {
                let mut console = Console::with_pos(0f32, top_height);
                console.set_bg_color(0x00000055);
                console.set_font_color(0xFFFFFFFF);
                console.set_font_size(0.4f32);
                let _ = console.write_str("Utf8 parse error.");
                console.draw(false);
            },
        }
    }
}
