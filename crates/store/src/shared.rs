//! Valor compartilhado observável (T1.4), sem dependência de UI.

use std::sync::{
    Arc, Mutex, MutexGuard, PoisonError, Weak,
    atomic::{AtomicBool, AtomicU64, Ordering},
};

type Listener<T> = Arc<dyn Fn(&T) + Send + Sync>;

struct Entry<T> {
    id: u64,
    active: Arc<AtomicBool>,
    listener: Listener<T>,
}

struct State<T> {
    value: T,
    listeners: Vec<Entry<T>>,
}

struct Inner<T> {
    state: Mutex<State<T>>,
    next_id: AtomicU64,
}

impl<T> Inner<T> {
    // Lock envenenado só ocorre se `T::clone`/`==` entrou em pânico; o estado
    // continua consistente, então seguimos em frente.
    fn lock(&self) -> MutexGuard<'_, State<T>> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

/// Valor com `get`/`set`/`subscribe`. Clonar o `Shared` compartilha o mesmo
/// valor entre threads.
pub struct Shared<T> {
    inner: Arc<Inner<T>>,
}

impl<T> Clone for Shared<T> {
    fn clone(&self) -> Self {
        Self {
            inner: Arc::clone(&self.inner),
        }
    }
}

impl<T: Clone + PartialEq> Shared<T> {
    pub fn new(value: T) -> Self {
        Self {
            inner: Arc::new(Inner {
                state: Mutex::new(State {
                    value,
                    listeners: Vec::new(),
                }),
                next_id: AtomicU64::new(0),
            }),
        }
    }

    pub fn get(&self) -> T {
        self.inner.lock().value.clone()
    }

    /// Troca o valor e avisa os ouvintes, mas só se ele mudou. Devolve se
    /// mudou. Os ouvintes rodam na thread de quem chamou, sem nenhum lock
    /// preso, então podem chamar `get`/`set`/`subscribe` à vontade. Com `set`
    /// concorrente de threads diferentes a ordem das notificações não é
    /// garantida; quem precisa do valor mais novo lê com `get`.
    pub fn set(&self, value: T) -> bool {
        let (snapshot, listeners) = {
            let mut state = self.inner.lock();
            if state.value == value {
                return false;
            }
            state.value = value.clone();
            let listeners: Vec<_> = state
                .listeners
                .iter()
                .map(|e| (Arc::clone(&e.active), Arc::clone(&e.listener)))
                .collect();
            (value, listeners)
        };
        for (active, listener) in listeners {
            // Quem soltou a assinatura depois do snapshot não é mais chamado.
            if active.load(Ordering::Acquire) {
                listener(&snapshot);
            }
        }
        true
    }

    /// Registra um ouvinte, chamado a cada mudança (não na hora de assinar).
    /// Soltar o `Subscription` cancela: nenhuma chamada nova começa depois
    /// disso, embora uma já em andamento em outra thread possa terminar.
    #[must_use = "soltar a assinatura a cancela na hora"]
    pub fn subscribe(&self, listener: impl Fn(&T) + Send + Sync + 'static) -> Subscription<T> {
        let id = self.inner.next_id.fetch_add(1, Ordering::Relaxed);
        let active = Arc::new(AtomicBool::new(true));
        self.inner.lock().listeners.push(Entry {
            id,
            active: Arc::clone(&active),
            listener: Arc::new(listener),
        });
        Subscription {
            id,
            active,
            inner: Arc::downgrade(&self.inner),
        }
    }
}

pub struct Subscription<T> {
    id: u64,
    active: Arc<AtomicBool>,
    inner: Weak<Inner<T>>,
}

impl<T> Drop for Subscription<T> {
    fn drop(&mut self) {
        self.active.store(false, Ordering::Release);
        if let Some(inner) = self.inner.upgrade() {
            inner.lock().listeners.retain(|e| e.id != self.id);
        }
    }
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::AtomicUsize;

    use super::*;

    fn recorder() -> (Arc<Mutex<Vec<i32>>>, impl Fn(&i32) + Send + Sync + 'static) {
        let seen = Arc::new(Mutex::new(Vec::new()));
        let s = Arc::clone(&seen);
        (seen, move |v: &i32| s.lock().unwrap().push(*v))
    }

    #[test]
    fn get_and_set() {
        let v = Shared::new(1);
        assert_eq!(v.get(), 1);
        assert!(v.set(2));
        assert_eq!(v.get(), 2);
    }

    #[test]
    fn notifies_only_on_change_and_not_on_subscribe() {
        let v = Shared::new(1);
        let (seen, f) = recorder();
        let _sub = v.subscribe(f);
        assert!(seen.lock().unwrap().is_empty());
        assert!(!v.set(1));
        assert!(v.set(2));
        assert!(!v.set(2));
        assert!(v.set(3));
        assert_eq!(*seen.lock().unwrap(), [2, 3]);
    }

    #[test]
    fn drop_cancels_subscription() {
        let v = Shared::new(0);
        let (seen, f) = recorder();
        let (other, g) = recorder();
        let sub = v.subscribe(f);
        let _keep = v.subscribe(g);
        v.set(1);
        drop(sub);
        v.set(2);
        assert_eq!(*seen.lock().unwrap(), [1]);
        assert_eq!(*other.lock().unwrap(), [1, 2]);
        assert_eq!(v.inner.lock().listeners.len(), 1);
    }

    #[test]
    fn listener_can_reenter_without_deadlock() {
        let v = Shared::new(0);
        let v2 = v.clone();
        let reads = Arc::new(Mutex::new(Vec::new()));
        let r = Arc::clone(&reads);
        let _sub = v.subscribe(move |n| {
            r.lock().unwrap().push(v2.get());
            if *n == 1 {
                v2.set(10); // set dentro do ouvinte
            }
        });
        v.set(1);
        assert_eq!(v.get(), 10);
        assert_eq!(*reads.lock().unwrap(), [1, 10]);
    }

    #[test]
    fn listener_can_cancel_a_later_listener_before_it_runs() {
        let v = Shared::new(0);
        let hits = Arc::new(AtomicUsize::new(0));
        let h = Arc::clone(&hits);
        let victim = Arc::new(Mutex::new(None));
        let vic = Arc::clone(&victim);
        let _first = v.subscribe(move |_| {
            vic.lock().unwrap().take();
        });
        *victim.lock().unwrap() = Some(v.subscribe(move |_| {
            h.fetch_add(1, Ordering::SeqCst);
        }));
        v.set(1);
        assert_eq!(hits.load(Ordering::SeqCst), 0);
    }

    #[test]
    fn subscription_does_not_keep_value_alive() {
        let v = Shared::new(0);
        let sub = v.subscribe(|_| {});
        drop(v);
        drop(sub); // não deve entrar em pânico
    }

    #[test]
    fn many_threads_end_consistent() {
        let v = Shared::new(0_i32);
        let count = Arc::new(AtomicUsize::new(0));
        let c = Arc::clone(&count);
        let _sub = v.subscribe(move |_| {
            c.fetch_add(1, Ordering::SeqCst);
        });
        let handles: Vec<_> = (1..=8)
            .map(|t| {
                let v = v.clone();
                std::thread::spawn(move || {
                    for i in 0..100 {
                        let _ = v.set(t * 1000 + i);
                    }
                })
            })
            .collect();
        for h in handles {
            h.join().unwrap();
        }
        let last = v.get();
        assert!((1000..9000).contains(&last));
        assert!(count.load(Ordering::SeqCst) >= 8 * 100 / 2);
    }
}
