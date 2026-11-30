use std::{
    sync::{Condvar, Mutex},
    time::Duration,
};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Mode {
    Active,
    Paused,
    Sleeping,
    Exit,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Input {
    Pause,
    Resume,
    Sleep,
    Wake,
    Exit,
}

#[derive(Clone, Copy, Debug, Default)]
struct State {
    paused: bool,
    sleeping: bool,
    exit: bool,
    generation: u64,
}

impl State {
    fn mode(self) -> Mode {
        if self.exit {
            Mode::Exit
        } else if self.paused {
            Mode::Paused
        } else if self.sleeping {
            Mode::Sleeping
        } else {
            Mode::Active
        }
    }
}

#[derive(Default)]
pub struct Control {
    state: Mutex<State>,
    changed: Condvar,
}

impl Control {
    pub fn apply(&self, input: Input) {
        let mut state = self.state.lock().expect("control mutex");
        let old_mode = state.mode();
        match input {
            Input::Pause => state.paused = true,
            Input::Resume => state.paused = false,
            Input::Sleep => state.sleeping = true,
            Input::Wake => state.sleeping = false,
            Input::Exit => state.exit = true,
        }
        if state.mode() != old_mode {
            state.generation += 1;
            self.changed.notify_one();
        }
    }

    pub fn snapshot(&self) -> (Mode, u64) {
        let state = self.state.lock().expect("control mutex");
        (state.mode(), state.generation)
    }

    pub fn permits(&self, generation: u64) -> bool {
        self.snapshot() == (Mode::Active, generation)
    }

    pub fn wait(&self, generation: u64, timeout: Option<Duration>) {
        let unchanged = |state: &mut State| state.generation == generation;
        let state = self.state.lock().expect("control mutex");
        if let Some(timeout) = timeout {
            drop(
                self.changed
                    .wait_timeout_while(state, timeout, unchanged)
                    .expect("control mutex"),
            );
        } else {
            drop(
                self.changed
                    .wait_while(state, unchanged)
                    .expect("control mutex"),
            );
        }
    }
}
