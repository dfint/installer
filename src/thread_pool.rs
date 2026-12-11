use eframe::egui;
use std::{
  sync::mpsc::{Receiver, SendError, Sender, TryIter, channel},
  thread,
};

pub struct PoolSender<T> {
  tx: Sender<T>,
  egui_ctx: Option<egui::Context>,
}

impl<T> Clone for PoolSender<T> {
  fn clone(&self) -> Self {
    Self {
      tx: self.tx.clone(),
      egui_ctx: self.egui_ctx.clone(),
    }
  }
}

impl<T> PoolSender<T> {
  pub fn send(&self, msg: T) -> Result<(), SendError<T>> {
    let result = self.tx.send(msg);
    if result.is_ok()
      && let Some(ctx) = &self.egui_ctx
    {
      ctx.request_repaint();
    }
    result
  }
}

pub struct ThreadPool<T> {
  tx: Sender<T>,
  rx: Receiver<T>,
  egui_ctx: Option<egui::Context>,
}

impl<T: Send + 'static> ThreadPool<T> {
  pub fn new() -> Self {
    let (tx, rx) = channel::<T>();
    ThreadPool {
      tx,
      rx,
      egui_ctx: None,
    }
  }

  pub fn set_egui_ctx(&mut self, ctx: &egui::Context) {
    if self.egui_ctx.is_none() {
      self.egui_ctx = Some(ctx.clone());
    }
  }

  pub fn execute<O>(&self, task: impl FnOnce() -> O + Send + 'static, message: impl FnOnce(O) -> T + Send + 'static) {
    let sender = self.sender();
    thread::spawn(move || {
      let _ = sender.send(message(task()));
    });
  }

  pub fn sender(&self) -> PoolSender<T> {
    PoolSender {
      tx: self.tx.clone(),
      egui_ctx: self.egui_ctx.clone(),
    }
  }

  pub fn poll(&self) -> TryIter<'_, T> {
    self.rx.try_iter()
  }
}
