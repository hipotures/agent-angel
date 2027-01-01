//! Per-capability live channels. A closed socket never accepts requests.
use std::{collections::HashMap, sync::Mutex};
use tokio::sync::mpsc;

pub struct Connections<T>(Mutex<HashMap<String, mpsc::Sender<T>>>);
impl<T> Default for Connections<T> {
    fn default() -> Self {
        Self(Mutex::new(HashMap::new()))
    }
}

impl<T> Connections<T> {
    pub fn register(&self, id: &str, tx: mpsc::Sender<T>) {
        let mut connections = self.0.lock().unwrap();
        connections.retain(|_, sender| !sender.is_closed());
        connections.insert(id.to_owned(), tx);
    }
    pub fn get(&self, id: &str) -> Option<mpsc::Sender<T>> {
        self.0
            .lock()
            .unwrap()
            .get(id)
            .filter(|tx| !tx.is_closed())
            .cloned()
    }
}
