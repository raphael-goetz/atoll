//! Actions with identical semantics in both clients.

use uuid::Uuid;

/// Both editions walk up to a quarter block per client tick and land on
/// the exact target. Neither predicts a route around obstacles.
pub(crate) fn walk_steps(
    start: [f64; 3],
    target: [f64; 3],
) -> Option<impl Iterator<Item = [f64; 3]>> {
    let delta: [f64; 3] = std::array::from_fn(|i| target[i] - start[i]);
    let distance = delta[0].hypot(delta[1]).hypot(delta[2]);
    let [x, y, z] = target;
    if !distance.is_finite() || x.abs() > 3.0e7 || y.abs() > 2.0e7 || z.abs() > 3.0e7 {
        return None;
    }
    let steps = (distance * 4.0).ceil() as u32;
    Some((1..=steps).map(move |step| {
        if step == steps {
            target
        } else {
            let fraction = f64::from(step) / f64::from(steps);
            std::array::from_fn(|i| start[i] + delta[i] * fraction)
        }
    }))
}

/// A player for scenarios that run unchanged on either edition.
/// Positions are measured at the feet. Inventory windows and events keep
/// their edition-specific types and live on the concrete clients.
#[async_trait::async_trait]
pub trait TestPlayer: Send + Sync {
    /// Error returned by this edition.
    type Error: std::error::Error + Send + Sync + 'static;
    /// Login identity.
    fn uuid(&self) -> Uuid;
    /// Runtime entity identifier.
    fn entity_id(&self) -> i32;
    /// Current position in blocks.
    fn position(&self) -> [f64; 3];
    /// Send public chat.
    async fn chat(&self, text: &str) -> Result<(), Self::Error>;
    /// Run a command without the leading slash.
    async fn command(&self, text: &str) -> Result<(), Self::Error>;
    /// Walk in a straight line to a reachable position.
    async fn move_to(&mut self, x: f64, y: f64, z: f64) -> Result<(), Self::Error>;
    /// Change the viewing direction in degrees.
    async fn look(&mut self, yaw: f32, pitch: f32) -> Result<(), Self::Error>;
    /// Attack a nearby entity.
    async fn attack(&self, entity_id: i32) -> Result<(), Self::Error>;
    /// Select a slot from zero through eight.
    async fn select_hotbar(&self, slot: i16) -> Result<(), Self::Error>;
    /// Request a new spawn after death.
    async fn respawn(&self) -> Result<(), Self::Error>;
}

macro_rules! player {
    ($bot:ty, $error:ty) => {
        #[async_trait::async_trait]
        impl TestPlayer for $bot {
            type Error = $error;
            fn uuid(&self) -> Uuid {
                self.uuid()
            }
            fn entity_id(&self) -> i32 {
                self.entity_id()
            }
            fn position(&self) -> [f64; 3] {
                self.position()
            }
            async fn chat(&self, text: &str) -> Result<(), Self::Error> {
                self.chat(text).await
            }
            async fn command(&self, text: &str) -> Result<(), Self::Error> {
                self.command(text).await
            }
            async fn move_to(&mut self, x: f64, y: f64, z: f64) -> Result<(), Self::Error> {
                self.move_to(x, y, z).await
            }
            async fn look(&mut self, yaw: f32, pitch: f32) -> Result<(), Self::Error> {
                self.look(yaw, pitch).await
            }
            async fn attack(&self, id: i32) -> Result<(), Self::Error> {
                self.attack(id).await
            }
            async fn select_hotbar(&self, slot: i16) -> Result<(), Self::Error> {
                self.select_hotbar(slot).await
            }
            async fn respawn(&self) -> Result<(), Self::Error> {
                self.respawn().await
            }
        }
    };
}

player!(crate::Bot, crate::BotError);
player!(crate::bedrock::Bot, crate::bedrock::Error);
