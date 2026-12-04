//! The gameplay's data leaf: components, resources, messages, pure resolvers
//! and system sets. No systems live here — `gd-game` adds those; `gd-render`
//! reads this crate directly. Layering: `docs/architecture.md`.
//!
//! Binary size: a component or resource that derives `Clone` also carries `#[component(clone_behavior = Ignore)]`
//! (nothing clones entities, and bevy's default behaviour instantiates a clone handler per type). A system with a
//! large body carries `#[inline(never)]`: bevy inlines a system into both `run_unsafe` and
//! `run_without_applying_deferred`, which would duplicate the body.
//! A single component goes onto an entity with [`EntityPut`] (`put` / `try_put` / `try_strip`), not `insert::<C>`: bevy
//! instantiates the whole archetype move for every bundle type. `add_msg` checks and inserts through shared
//! type-erased helpers (`has_resource`, `insert_resource_ptr`); only the registration and the value's move are per type.
// Bevy system parameters are long by nature.
#![allow(clippy::type_complexity)]
#![no_std]
extern crate alloc;
#[cfg(test)]
extern crate std;

/// `init_resource` for a `Default` resource, without the per-type `FromWorld` plumbing `init_resource::<T>`
/// instantiates: a resource already present (a test harness, an earlier plugin) is kept.
pub trait InitDefault {
    fn init_default<T: bevy_ecs::resource::Resource + Default>(&mut self) -> &mut Self;
}

impl InitDefault for bevy_ecs::world::World {
    #[inline(never)]
    fn init_default<T: bevy_ecs::resource::Resource + Default>(&mut self) -> &mut Self {
        if !self.contains_resource::<T>() {
            self.insert_resource(T::default());
        }
        self
    }
}

impl InitDefault for bevy_app::App {
    #[inline(never)]
    fn init_default<T: bevy_ecs::resource::Resource + Default>(&mut self) -> &mut Self {
        if !self.world().contains_resource::<T>() {
            self.insert_resource(T::default());
        }
        self
    }
}

/// `add_message` without the per-type plumbing bevy's `register_message::<T>` instantiates (two `FromWorld`
/// initialisations, a registry entry per type): inserts `Messages<T>` and files its buffer swap in `MsgRegistry`,
/// which one system in `First` (next to bevy's own message update, same run condition) steps once per frame.
/// A queue that already exists (a test harness, bevy's own plugins) is kept and left to whoever registered it.
pub trait AddMsg {
    fn add_msg<T: bevy_ecs::message::Message>(&mut self) -> &mut Self;
}

impl AddMsg for bevy_app::App {
    #[inline(never)]
    fn add_msg<T: bevy_ecs::message::Message>(&mut self) -> &mut Self {
        use bevy_ecs::message::Messages;
        if !has_resource(self.world(), core::any::TypeId::of::<Messages<T>>()) {
            let id = insert_value(self.world_mut(), Messages::<T>::default());
            push_msg_entry(self, id, swap_buffers::<T>);
        }
        self
    }
}

/// Single-component inserts and removals on an entity through one type-erased path. `EntityCommands::insert::<B>`
/// instantiates the whole archetype move per bundle type; `put` / `try_put` / `try_strip` of one component go
/// through `insert_by_id` / `remove_by_id`, which every component type shares, so a component type costs a few
/// lines instead of a copy. The effect is that of `insert` / `try_insert` / `try_remove` of that component
/// (required components and hooks included); several components stay one `insert` of a tuple (one move).
pub trait EntityPut {
    /// `insert`: a missing entity at apply time panics.
    fn put<C: bevy_ecs::component::Component>(&mut self, component: C) -> &mut Self;
    /// `try_insert`: a missing entity at apply time is ignored.
    fn try_put<C: bevy_ecs::component::Component>(&mut self, component: C) -> &mut Self;
    /// `try_remove`.
    fn try_strip<C: bevy_ecs::component::Component>(&mut self) -> &mut Self;
}

impl EntityPut for bevy_ecs::system::EntityCommands<'_> {
    fn put<C: bevy_ecs::component::Component>(&mut self, component: C) -> &mut Self {
        let entity = self.id();
        self.commands_mut().queue_silenced(Put {
            entity,
            value: component,
            strict: true,
        });
        self
    }

    fn try_put<C: bevy_ecs::component::Component>(&mut self, component: C) -> &mut Self {
        let entity = self.id();
        self.commands_mut().queue_silenced(Put {
            entity,
            value: component,
            strict: false,
        });
        self
    }

    fn try_strip<C: bevy_ecs::component::Component>(&mut self) -> &mut Self {
        let entity = self.id();
        self.commands_mut()
            .queue_silenced(Strip::<C>(entity, core::marker::PhantomData));
        self
    }
}

struct Put<C> {
    entity: bevy_ecs::entity::Entity,
    value: C,
    strict: bool,
}

impl<C: bevy_ecs::component::Component> bevy_ecs::system::Command for Put<C> {
    type Out = ();

    fn apply(self, world: &mut bevy_ecs::world::World) {
        if !alive(world, self.entity) {
            if self.strict {
                missing(self.entity);
            }
            return;
        }
        let id = world.register_component::<C>();
        let entity = self.entity;
        bevy_ecs::ptr::OwningPtr::make(self.value, |ptr| put_by_id(world, entity, id, ptr));
    }
}

struct Strip<C>(
    bevy_ecs::entity::Entity,
    core::marker::PhantomData<fn() -> C>,
);

impl<C: bevy_ecs::component::Component> bevy_ecs::system::Command for Strip<C> {
    type Out = ();

    fn apply(self, world: &mut bevy_ecs::world::World) {
        if let Some(id) = world.component_id::<C>() {
            strip_by_id(world, self.0, id);
        }
    }
}

/// Whether a resource of type `type_id` exists (`contains_resource` without a copy per type).
#[inline(never)]
fn has_resource(world: &bevy_ecs::world::World, type_id: core::any::TypeId) -> bool {
    world.components().get_valid_id(type_id).is_some_and(|id| world.contains_resource_by_id(id))
}

/// `insert_resource` with only the registration and the move per type; returns the resource's id.
#[inline(always)]
fn insert_value<T: bevy_ecs::resource::Resource>(
    world: &mut bevy_ecs::world::World,
    value: T,
) -> bevy_ecs::component::ComponentId {
    let id = world.register_component::<T>();
    bevy_ecs::ptr::OwningPtr::make(value, |ptr| insert_resource_ptr(world, id, ptr));
    id
}

/// `ptr` points at a value of the resource type `id` was registered for.
#[inline(never)]
fn insert_resource_ptr(
    world: &mut bevy_ecs::world::World,
    id: bevy_ecs::component::ComponentId,
    ptr: bevy_ecs::ptr::OwningPtr<'_>,
) {
    // SAFETY: `ptr` is a value of the resource type `id` was registered for, handed over by `insert_value`.
    unsafe { world.insert_resource_by_id(id, ptr, bevy_ecs::change_detection::MaybeLocation::caller()) };
}

#[inline(never)]
fn alive(world: &bevy_ecs::world::World, entity: bevy_ecs::entity::Entity) -> bool {
    world.get_entity(entity).is_ok()
}

#[inline(never)]
fn missing(entity: bevy_ecs::entity::Entity) {
    panic!("cannot insert a component: {entity} does not exist");
}

/// `entity` is alive and `ptr` points at the component `id` was registered for.
#[inline(never)]
fn put_by_id(
    world: &mut bevy_ecs::world::World,
    entity: bevy_ecs::entity::Entity,
    id: bevy_ecs::component::ComponentId,
    ptr: bevy_ecs::ptr::OwningPtr<'_>,
) {
    // SAFETY: `ptr` is the value of the component type `id` was registered for, handed over by `Put::apply`.
    unsafe { world.entity_mut(entity).insert_by_id(id, ptr) };
}

#[inline(never)]
fn strip_by_id(
    world: &mut bevy_ecs::world::World,
    entity: bevy_ecs::entity::Entity,
    id: bevy_ecs::component::ComponentId,
) {
    if let Ok(mut e) = world.get_entity_mut(entity) {
        e.remove_by_id(id);
    }
}

struct MsgEntry {
    id: bevy_ecs::component::ComponentId,
    previously_updated: bool,
    update: unsafe fn(bevy_ecs::change_detection::MutUntyped<'_>),
}

#[derive(bevy_ecs::resource::Resource, Default)]
struct MsgRegistry(alloc::vec::Vec<MsgEntry>);

/// # Safety
/// `queue` must point at a `Messages<T>`.
unsafe fn swap_buffers<T: bevy_ecs::message::Message>(
    queue: bevy_ecs::change_detection::MutUntyped<'_>,
) {
    use bevy_ecs::change_detection::DetectChangesMut;
    // SAFETY: the caller passes the `Messages<T>` resource registered with this function.
    unsafe { queue.with_type::<bevy_ecs::message::Messages<T>>() }
        .bypass_change_detection()
        .update();
}

#[inline(never)]
fn push_msg_entry(
    app: &mut bevy_app::App,
    id: bevy_ecs::component::ComponentId,
    update: unsafe fn(bevy_ecs::change_detection::MutUntyped<'_>),
) {
    msg_registry(app).0.push(MsgEntry { id, previously_updated: false, update });
}

#[inline(never)]
fn msg_registry(app: &mut bevy_app::App) -> bevy_ecs::change_detection::Mut<'_, MsgRegistry> {
    use bevy_ecs::message::{
        MessageUpdateSystems, message_update_condition, message_update_system,
    };
    use bevy_ecs::schedule::IntoScheduleConfigs;
    if !app.world().contains_resource::<MsgRegistry>() {
        app.insert_resource(MsgRegistry::default());
        app.add_systems(
            bevy_app::First,
            step_messages
                .in_set(MessageUpdateSystems)
                .before(message_update_system)
                .run_if(message_update_condition),
        );
    }
    app.world_mut().resource_mut::<MsgRegistry>()
}

/// Swaps the buffers of every registered queue that was written since this system last ran, or that still holds
/// messages from the swap before. Runs ahead of bevy's update system so both see the same `ShouldUpdateMessages`.
fn step_messages(
    world: &mut bevy_ecs::world::World,
    mut last_run: bevy_ecs::system::Local<bevy_ecs::change_detection::Tick>,
) {
    world.try_resource_scope(
        |world, mut registry: bevy_ecs::change_detection::Mut<MsgRegistry>| {
            for entry in &mut registry.0 {
                if let Some(queue) = world.get_resource_mut_by_id(entry.id) {
                    let changed = queue.has_changed_since(*last_run);
                    if entry.previously_updated || changed {
                        // SAFETY: `entry.update` was registered for the queue stored under `entry.id`.
                        unsafe { (entry.update)(queue) };
                        entry.previously_updated = changed || !entry.previously_updated;
                    }
                }
            }
        },
    );
    *last_run = world.change_tick();
}

#[doc(hidden)]
pub use spin as __spin;

/// A fixed record name as an interned [`Sym`](gd_formats::sym::Sym), looked up once (not per call).
#[macro_export]
macro_rules! fixed_sym {
    ($name:expr) => {{
        static S: $crate::__spin::Once<::gd_formats::sym::Sym> = $crate::__spin::Once::new();
        *S.call_once(|| ::gd_formats::sym::Sym::new($name))
    }};
}

pub mod prelude {
    pub use super::time::{RealTime, Time};
    pub use super::{AddMsg, EntityPut, InitDefault};
    pub use bevy_app::prelude::*;
    pub use bevy_ecs::prelude::*;
    pub use bevy_platform::prelude::*;
    pub use bevy_utils::prelude::*;
    pub use gd_platform::math::Float as _;
    pub use gd_scene::math::prelude::*;
    pub use gd_scene::transform::prelude::*;
    pub use log::{debug, error, info, warn};
}

pub mod afflictions;
pub mod ascendant;
pub mod backdrop;
pub mod camera;
pub mod casting;
pub mod char_sounds;
pub mod character;
pub mod combat;
pub mod combat_sounds;
pub mod consumables;
pub mod creature;
pub mod data;
pub mod day_clock;
pub mod entry;
pub mod factions;
pub mod floating;
pub mod frame;
#[cfg(feature = "dev")]
pub mod hooks;
pub mod illusion;
pub mod inventory;
pub mod levels;
pub mod monster_skills;
pub mod monsters;
pub mod notify;
pub mod options;
pub mod pause;
pub mod pets;
pub mod player;
pub mod player_orders;
pub mod progress;
pub mod reflect_link;
pub mod riftgates;
pub mod rng;
pub mod rules;
pub mod save;
pub mod secondary;
pub mod session;
pub mod shapeshift;
pub mod sheet_dps;
pub mod skill_buffs;
pub mod skill_fx;
pub mod stack;
pub mod stash;
pub mod state;
pub mod story;
pub mod story_env;
pub mod synergy;
pub mod time;
pub mod turning;
pub mod visuals;
pub mod weak_cache;
pub mod weapon_pool;
pub mod world;
