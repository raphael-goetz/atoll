//! The last reading of the installed parts. A new one takes a while, because
//! it checks every file.

use std::sync::{Arc, Mutex, MutexGuard, PoisonError, TryLockError};

/// How well a reading describes the parts of today.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Age {
    /// It says everything.
    Current,
    /// The parts are the same, but one that does not run may have recovered.
    Due,
    /// Other parts are installed now.
    Old,
}

/// One caller at a time renews the reading. Nobody else waits for that, as
/// long as the parts are the same.
pub struct Latest<T> {
    last: Mutex<Option<Arc<T>>>,
    turn: Mutex<()>,
}

impl<T> Default for Latest<T> {
    fn default() -> Self {
        Self {
            last: Mutex::default(),
            turn: Mutex::default(),
        }
    }
}

impl<T> Latest<T> {
    fn last(&self) -> MutexGuard<'_, Option<Arc<T>>> {
        self.last.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// The last reading if it still says enough, or a new one.
    pub fn get<E>(
        &self,
        age: impl Fn(&T) -> Age,
        read: impl FnOnce() -> Result<T, E>,
    ) -> Result<Arc<T>, E> {
        let known = |due: bool| {
            let last = self.last().clone();
            last.filter(|last| match age(last) {
                Age::Current => true,
                Age::Due => due,
                Age::Old => false,
            })
        };
        if let Some(last) = known(false) {
            return Ok(last);
        }
        let turn = match self.turn.try_lock() {
            Ok(turn) => turn,
            Err(TryLockError::Poisoned(turn)) => turn.into_inner(),
            Err(TryLockError::WouldBlock) => {
                if let Some(last) = known(true) {
                    return Ok(last);
                }
                self.turn.lock().unwrap_or_else(PoisonError::into_inner)
            }
        };
        // Somebody else can have finished in the meantime.
        if let Some(last) = known(false) {
            return Ok(last);
        }
        let next = Arc::new(read()?);
        *self.last() = Some(next.clone());
        drop(turn);
        Ok(next)
    }
}

#[cfg(test)]
mod tests {
    use std::{sync::mpsc, thread};

    use super::*;

    #[test]
    fn another_look_at_a_broken_part_keeps_nobody_waiting() {
        let latest = Latest::default();
        assert_eq!(
            latest.get::<()>(|_| Age::Current, || Ok(1)),
            Ok(Arc::new(1))
        );
        let (reading, started) = mpsc::channel();
        let (finish, finished) = mpsc::channel::<()>();
        thread::scope(|scope| {
            let latest = &latest;
            let slow = scope.spawn(move || {
                latest.get::<()>(
                    |_| Age::Due,
                    || {
                        reading.send(()).unwrap();
                        finished.recv().unwrap();
                        Ok(2)
                    },
                )
            });
            started.recv().unwrap();
            let other = latest.get::<()>(|_| Age::Due, || panic!("one look is enough"));
            assert_eq!(other, Ok(Arc::new(1)));
            // Other parts need a new reading, and one is enough for everybody.
            let age = |last: &i32| if *last == 1 { Age::Old } else { Age::Current };
            let late = scope.spawn(move || latest.get::<()>(age, || panic!("two readings")));
            finish.send(()).unwrap();
            assert_eq!(slow.join().unwrap(), Ok(Arc::new(2)));
            assert_eq!(late.join().unwrap(), Ok(Arc::new(2)));
        });
        // A reading that fails leaves the last one alone.
        assert_eq!(latest.get(|_| Age::Due, || Err("damaged")), Err("damaged"));
        let last = latest.get::<()>(|_| Age::Current, || Ok(3));
        assert_eq!(last, Ok(Arc::new(2)));
    }
}
