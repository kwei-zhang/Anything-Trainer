//! A tiny stand-in game used to test Anything-Trainer.
//!
//! It stores values the way real games do, so the trainer can be tested end
//! to end without a real game:
//!
//! - integers and floats on the heap (`health`, `gold`, `stamina`, ...);
//! - a static pointer, [`WORLD`], leading to them through a pointer chain
//!   (`WORLD -> World.player -> Player.health`);
//! - small functions that write each value ([`take_damage`], [`spend_gold`],
//!   ...), targets for "find what writes" and code patches.
//!
//! It is driven by one text command per line on stdin, so tests can script it.

use std::hint::black_box;
use std::mem::offset_of;
use std::sync::atomic::{AtomicPtr, Ordering};

/// Static root of the pointer chain. `main` stores the live world here.
pub static WORLD: AtomicPtr<World> = AtomicPtr::new(std::ptr::null_mut());

#[repr(C)]
#[derive(Debug, Clone, PartialEq)]
pub struct Player {
    pub health: i32,
    pub max_health: i32,
    pub ammo: i32,
    pub max_ammo: i32,
    pub stamina: f32,
    pub position: [f32; 3],
}

#[repr(C)]
#[derive(Debug, Clone, PartialEq)]
pub struct Inventory {
    pub gold: u32,
    pub potions: u16,
}

#[repr(C)]
#[derive(Debug)]
pub struct World {
    pub player: Box<Player>,
    pub inventory: Box<Inventory>,
    pub turn: u64,
}

impl Default for World {
    fn default() -> Self {
        Self {
            player: Box::new(Player {
                health: 100,
                max_health: 100,
                ammo: 30,
                max_ammo: 30,
                stamina: 100.0,
                position: [0.0, 0.0, 0.0],
            }),
            inventory: Box::new(Inventory {
                gold: 500,
                potions: 3,
            }),
            turn: 0,
        }
    }
}

#[inline(never)]
pub fn take_damage(player: &mut Player, amount: i32) {
    player.health = (player.health - black_box(amount)).max(0);
}

#[inline(never)]
pub fn spend_gold(inventory: &mut Inventory, amount: u32) -> bool {
    if inventory.gold < amount {
        return false;
    }
    inventory.gold -= black_box(amount);
    true
}

#[inline(never)]
pub fn earn_gold(inventory: &mut Inventory, amount: u32) {
    inventory.gold = inventory.gold.saturating_add(black_box(amount));
}

#[inline(never)]
pub fn fire_weapon(player: &mut Player) -> bool {
    if player.ammo <= 0 {
        return false;
    }
    player.ammo -= black_box(1);
    true
}

#[inline(never)]
pub fn sprint(player: &mut Player) {
    player.stamina = (player.stamina - black_box(12.5)).max(0.0);
    player.position[0] += 1.0;
}

/// What a command asks the main loop to do.
#[derive(Debug, PartialEq)]
pub enum Outcome {
    Reply(String),
    Quit,
}

pub const HELP: &str = "commands: status | damage N | heal | spend N | earn N | shoot | reload | \
                        run | rest | addr | help | quit";

/// The game: a heap-allocated [`World`] with a stable address.
#[derive(Debug, Default)]
pub struct Game {
    world: Box<World>,
}

impl Game {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn world(&self) -> &World {
        &self.world
    }

    /// Raw pointer to the world, for publishing in [`WORLD`].
    pub fn world_ptr(&mut self) -> *mut World {
        &mut *self.world
    }

    /// Run one command line and return the reply.
    pub fn execute(&mut self, line: &str) -> Outcome {
        let mut parts = line.split_whitespace();
        let Some(command) = parts.next() else {
            return Outcome::Reply(String::new());
        };
        let arg = parts.next();
        let world = &mut *self.world;
        let reply = match command {
            "status" => Ok(()),
            "damage" => parse_amount(arg).map(|n| take_damage(&mut world.player, n)),
            "heal" => {
                if world.inventory.potions == 0 {
                    Err("no potions left".to_string())
                } else {
                    world.inventory.potions -= 1;
                    world.player.health = world.player.max_health;
                    Ok(())
                }
            }
            "spend" => parse_amount(arg).and_then(|n| {
                spend_gold(&mut world.inventory, n)
                    .then_some(())
                    .ok_or_else(|| "not enough gold".to_string())
            }),
            "earn" => parse_amount(arg).map(|n| earn_gold(&mut world.inventory, n)),
            "shoot" => fire_weapon(&mut world.player)
                .then_some(())
                .ok_or_else(|| "out of ammo".to_string()),
            "reload" => {
                world.player.ammo = world.player.max_ammo;
                Ok(())
            }
            "run" => {
                sprint(&mut world.player);
                Ok(())
            }
            "rest" => {
                world.player.stamina = 100.0;
                Ok(())
            }
            "addr" => return Outcome::Reply(self.addresses()),
            "help" => return Outcome::Reply(HELP.to_string()),
            "quit" | "exit" => return Outcome::Quit,
            other => Err(format!("unknown command '{other}' ({HELP})")),
        };
        if command != "status" {
            world.turn += 1;
        }
        Outcome::Reply(match reply {
            Ok(()) => self.status(),
            Err(message) => format!("error={message}"),
        })
    }

    /// One line with every value, e.g. `health=100 max_health=100 ...`.
    pub fn status(&self) -> String {
        let p = &self.world.player;
        let i = &self.world.inventory;
        format!(
            "health={} max_health={} ammo={} stamina={:.1} gold={} potions={} turn={}",
            p.health, p.max_health, p.ammo, p.stamina, i.gold, i.potions, self.world.turn
        )
    }

    /// Addresses and offsets, so tests can check what the trainer finds.
    pub fn addresses(&self) -> String {
        let world: *const World = &*self.world;
        let player: *const Player = &*self.world.player;
        let inventory: *const Inventory = &*self.world.inventory;
        format!(
            "world_static={:#x} world={:#x} player={:#x} inventory={:#x} \
             health={:#x} ammo={:#x} stamina={:#x} gold={:#x} \
             offset_player={:#x} offset_inventory={:#x} offset_health={:#x} offset_gold={:#x} \
             fn_take_damage={:#x}",
            &WORLD as *const _ as usize,
            world as usize,
            player as usize,
            inventory as usize,
            &self.world.player.health as *const _ as usize,
            &self.world.player.ammo as *const _ as usize,
            &self.world.player.stamina as *const _ as usize,
            &self.world.inventory.gold as *const _ as usize,
            offset_of!(World, player),
            offset_of!(World, inventory),
            offset_of!(Player, health),
            offset_of!(Inventory, gold),
            take_damage as *const () as usize,
        )
    }

    /// Publish this game's world in [`WORLD`] so the pointer chain resolves.
    pub fn publish(&mut self) {
        WORLD.store(self.world_ptr(), Ordering::SeqCst);
    }
}

fn parse_amount<T: std::str::FromStr>(arg: Option<&str>) -> Result<T, String> {
    let arg = arg.ok_or_else(|| "missing amount".to_string())?;
    arg.parse()
        .map_err(|_| format!("'{arg}' is not a valid amount"))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn reply(game: &mut Game, line: &str) -> String {
        match game.execute(line) {
            Outcome::Reply(s) => s,
            Outcome::Quit => panic!("unexpected quit"),
        }
    }

    fn field(line: &str, key: &str) -> String {
        line.split_whitespace()
            .find_map(|kv| kv.strip_prefix(&format!("{key}=")))
            .unwrap_or_else(|| panic!("no {key} in {line}"))
            .to_string()
    }

    #[test]
    fn starts_with_defaults() {
        let mut game = Game::new();
        assert_eq!(
            reply(&mut game, "status"),
            "health=100 max_health=100 ammo=30 stamina=100.0 gold=500 potions=3 turn=0"
        );
    }

    #[test]
    fn damage_and_heal() {
        let mut game = Game::new();
        assert_eq!(field(&reply(&mut game, "damage 30"), "health"), "70");
        assert_eq!(field(&reply(&mut game, "damage 500"), "health"), "0");
        let healed = reply(&mut game, "heal");
        assert_eq!(field(&healed, "health"), "100");
        assert_eq!(field(&healed, "potions"), "2");
        assert_eq!(field(&healed, "turn"), "3");
    }

    #[test]
    fn gold_cannot_go_negative() {
        let mut game = Game::new();
        assert_eq!(field(&reply(&mut game, "spend 120"), "gold"), "380");
        assert_eq!(reply(&mut game, "spend 1000"), "error=not enough gold");
        assert_eq!(field(&reply(&mut game, "earn 20"), "gold"), "400");
    }

    #[test]
    fn ammo_and_stamina() {
        let mut game = Game::new();
        for _ in 0..30 {
            reply(&mut game, "shoot");
        }
        assert_eq!(reply(&mut game, "shoot"), "error=out of ammo");
        assert_eq!(field(&reply(&mut game, "reload"), "ammo"), "30");
        assert_eq!(field(&reply(&mut game, "run"), "stamina"), "87.5");
    }

    #[test]
    fn bad_input_is_reported() {
        let mut game = Game::new();
        assert_eq!(reply(&mut game, "damage"), "error=missing amount");
        assert_eq!(
            reply(&mut game, "spend lots"),
            "error='lots' is not a valid amount"
        );
        assert!(reply(&mut game, "fly").starts_with("error=unknown command 'fly'"));
        assert_eq!(game.execute("quit"), Outcome::Quit);
    }

    #[test]
    fn pointer_chain_resolves_to_live_values() {
        let mut game = Game::new();
        game.publish();
        reply(&mut game, "damage 25");
        let addrs = reply(&mut game, "addr");
        let hex = |key: &str| usize::from_str_radix(&field(&addrs, key)[2..], 16).unwrap();

        // Follow the chain the way a trainer would: static -> world -> player -> health.
        let world = WORLD.load(Ordering::SeqCst) as usize;
        assert_eq!(world, hex("world"));
        let player = unsafe { *((world + hex("offset_player")) as *const usize) };
        assert_eq!(player, hex("player"));
        let health = unsafe { *((player + hex("offset_health")) as *const i32) };
        assert_eq!(health, 75);
        assert_eq!(player + hex("offset_health"), hex("health"));
    }
}
