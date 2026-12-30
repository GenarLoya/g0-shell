//! Estado compartido entre la barra, la bandeja y el panel de control: las entidades de
//! los módulos (una sola fuente de datos por cosa).

use crate::modules::{
    audio::Volume,
    bluetooth::Bluetooth,
    system::{Battery, Cpu, Disk, Memory, Network},
};
use gpui::{Entity, Global};

pub struct Shared {
    pub cpu: Entity<Cpu>,
    pub mem: Entity<Memory>,
    pub disk: Entity<Disk>,
    pub bat: Entity<Battery>,
    pub vol: Entity<Volume>,
    pub net: Entity<Network>,
    pub bt: Entity<Bluetooth>,
}

impl Global for Shared {}
