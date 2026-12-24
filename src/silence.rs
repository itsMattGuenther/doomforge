//! Takes the place of the soundtrack in builds without sound, for machines that have none.
use std::path::Path;

pub struct Music {
    pub volume: f32,
}

impl Music {
    pub fn new(_: &Path, volume: f32) -> Music {
        Music { volume }
    }
    pub fn playing(&self) -> bool {
        false
    }
    pub fn toggle(&mut self) {}
    pub fn intensity(&mut self, _: usize) {}
    pub fn set_volume(&mut self, _: f32) {}
    pub fn level(&self) -> f32 {
        0.0
    }
    pub fn status(&self, room: usize) -> String {
        "♪ silent build".chars().take(room).collect()
    }
}
