//! The host's own microphone and speaker. Every cpal stream (CoreAudio on
//! macOS) is built, started and dropped on an audio thread, never on the async
//! runtime or in the call actor: a HAL call can block for good, and a caller
//! waits for one only until its deadline. Input and output have a thread each,
//! so a microphone that never opens never holds up the speaker.

use std::any::Any;
use std::collections::HashMap;
use std::panic::AssertUnwindSafe;
use std::sync::mpsc as std_mpsc;
use std::sync::{Arc, Mutex, OnceLock, Weak};
use std::time::{Duration, Instant};

use tokio::sync::oneshot;

use super::VoiceResult;

/// Long enough for a Bluetooth headset to switch to its call profile.
pub(crate) const DEADLINE: Duration = Duration::from_secs(6);
const NOT_RESPONDING: &str = "The audio device is not responding";
const STOPPED: &str = "The audio thread stopped";
const POLL: Duration = Duration::from_millis(5);

type Job = Box<dyn FnOnce(&mut Streams) + Send>;

pub(crate) struct AudioThread {
    inner: Arc<Inner>,
}

struct Inner {
    jobs: std_mpsc::Sender<Job>,
    busy_since: Arc<Mutex<Option<Instant>>>,
}

/// The streams an audio thread holds, by handle.
pub(crate) struct Streams {
    open: HashMap<u64, Box<dyn Any>>,
    next: u64,
    owner: Weak<Inner>,
}

/// A stream kept on its audio thread; dropping this closes it there.
pub(crate) struct HostStream {
    id: u64,
    owner: Option<Arc<Inner>>,
}

impl AudioThread {
    pub(crate) fn spawn(name: &str) -> std::io::Result<Self> {
        let (jobs, rx) = std_mpsc::channel::<Job>();
        let busy_since = Arc::new(Mutex::new(None));
        let inner = Arc::new(Inner {
            jobs,
            busy_since: Arc::clone(&busy_since),
        });
        let owner = Arc::downgrade(&inner);
        std::thread::Builder::new()
            .name(name.to_string())
            .spawn(move || {
                let mut streams = Streams {
                    open: HashMap::new(),
                    next: 0,
                    owner,
                };
                for job in rx {
                    set_busy(&busy_since, Some(Instant::now()));
                    // A panicking backend fails its caller, not every later one.
                    let _ = std::panic::catch_unwind(AssertUnwindSafe(|| job(&mut streams)));
                    set_busy(&busy_since, None);
                }
            })?;
        Ok(Self { inner })
    }

    /// The microphone's thread.
    pub(crate) fn input() -> VoiceResult<&'static Self> {
        static INPUT: OnceLock<Option<AudioThread>> = OnceLock::new();
        shared(&INPUT, "ratspeak-audio-in")
    }

    /// The speaker's thread, for calls and voice messages.
    pub(crate) fn output() -> VoiceResult<&'static Self> {
        static OUTPUT: OnceLock<Option<AudioThread>> = OnceLock::new();
        shared(&OUTPUT, "ratspeak-audio-out")
    }

    pub(crate) async fn run<R: Send + 'static>(
        &self,
        deadline: Duration,
        work: impl FnOnce(&mut Streams) -> R + Send + 'static,
    ) -> VoiceResult<R> {
        self.inner.run(deadline, work).await
    }

    pub(crate) fn run_blocking<R: Send + 'static>(
        &self,
        deadline: Duration,
        work: impl FnOnce(&mut Streams) -> R + Send + 'static,
    ) -> VoiceResult<R> {
        self.inner.run_blocking(deadline, work)
    }
}

fn shared(
    cell: &'static OnceLock<Option<AudioThread>>,
    name: &str,
) -> VoiceResult<&'static AudioThread> {
    cell.get_or_init(|| AudioThread::spawn(name).ok())
        .as_ref()
        .ok_or_else(|| "Audio is unavailable".to_string())
}

fn set_busy(busy: &Mutex<Option<Instant>>, since: Option<Instant>) {
    *busy.lock().unwrap_or_else(|error| error.into_inner()) = since;
}

impl Inner {
    /// Queues `work`; one already stuck past the deadline fails it at once.
    fn submit<R: Send + 'static>(
        &self,
        deadline: Duration,
        work: impl FnOnce(&mut Streams) -> R + Send + 'static,
    ) -> VoiceResult<oneshot::Receiver<R>> {
        let stuck = self
            .busy_since
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .is_some_and(|since| since.elapsed() >= deadline);
        if stuck {
            return Err(NOT_RESPONDING.to_string());
        }
        let (reply, answer) = oneshot::channel();
        self.jobs
            .send(Box::new(move |streams| {
                // Its caller gave up: open nothing nobody waits for.
                if reply.is_closed() {
                    return;
                }
                let _ = reply.send(work(streams));
            }))
            .map_err(|_| STOPPED.to_string())?;
        Ok(answer)
    }

    async fn run<R: Send + 'static>(
        &self,
        deadline: Duration,
        work: impl FnOnce(&mut Streams) -> R + Send + 'static,
    ) -> VoiceResult<R> {
        let answer = self.submit(deadline, work)?;
        match tokio::time::timeout(deadline, answer).await {
            Ok(Ok(value)) => Ok(value),
            Ok(Err(_)) => Err(STOPPED.to_string()),
            Err(_) => Err(NOT_RESPONDING.to_string()),
        }
    }

    fn run_blocking<R: Send + 'static>(
        &self,
        deadline: Duration,
        work: impl FnOnce(&mut Streams) -> R + Send + 'static,
    ) -> VoiceResult<R> {
        let mut answer = self.submit(deadline, work)?;
        let until = Instant::now() + deadline;
        loop {
            match answer.try_recv() {
                Ok(value) => return Ok(value),
                Err(oneshot::error::TryRecvError::Closed) => return Err(STOPPED.to_string()),
                Err(oneshot::error::TryRecvError::Empty) if Instant::now() >= until => {
                    return Err(NOT_RESPONDING.to_string());
                }
                Err(oneshot::error::TryRecvError::Empty) => std::thread::sleep(POLL),
            }
        }
    }
}

impl Streams {
    /// Keeps `stream` on this thread until its handle drops.
    pub(crate) fn keep(&mut self, stream: impl Any) -> HostStream {
        self.next += 1;
        self.open.insert(self.next, Box::new(stream));
        HostStream {
            id: self.next,
            owner: self.owner.upgrade(),
        }
    }

    fn get<T: Any>(&mut self, id: u64) -> Option<&mut T> {
        self.open.get_mut(&id)?.downcast_mut()
    }
}

impl HostStream {
    /// Runs `work` on the stream, on its thread.
    pub(crate) fn run_blocking<T: Any, R: Send + 'static>(
        &self,
        deadline: Duration,
        work: impl FnOnce(&mut T) -> VoiceResult<R> + Send + 'static,
    ) -> VoiceResult<R> {
        let owner = self.owner.as_ref().ok_or_else(|| STOPPED.to_string())?;
        let id = self.id;
        owner.run_blocking(deadline, move |streams| {
            streams
                .get::<T>(id)
                .ok_or_else(|| "The audio stream is closed".to_string())
                .and_then(work)
        })?
    }
}

impl Drop for HostStream {
    fn drop(&mut self) {
        if let Some(owner) = self.owner.take() {
            let id = self.id;
            let _ = owner.jobs.send(Box::new(move |streams| {
                streams.open.remove(&id);
            }));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicBool, Ordering};

    /// Says on which thread it was dropped.
    struct Probe(Arc<Mutex<Option<String>>>);

    impl Drop for Probe {
        fn drop(&mut self) {
            *self.0.lock().unwrap() = std::thread::current().name().map(str::to_owned);
        }
    }

    fn wait_for(done: impl Fn() -> bool) {
        let until = Instant::now() + Duration::from_secs(5);
        while !done() {
            assert!(Instant::now() < until, "timed out");
            std::thread::sleep(Duration::from_millis(2));
        }
    }

    #[tokio::test]
    async fn a_kept_stream_lives_and_closes_on_its_thread() {
        let thread = AudioThread::spawn("test-audio-keep").unwrap();
        let dropped = Arc::new(Mutex::new(None));
        let probe = Probe(Arc::clone(&dropped));
        let stream = thread
            .run(DEADLINE, move |streams| streams.keep(probe))
            .await
            .unwrap();
        let read = stream.run_blocking(DEADLINE, |probe: &mut Probe| {
            Ok(probe.0.lock().unwrap().is_none())
        });
        assert_eq!(read, Ok(true), "the stream is reached where it lives");
        assert!(
            stream
                .run_blocking(DEADLINE, |_: &mut String| Ok(()))
                .is_err(),
            "a stream of another type is not there"
        );
        drop(stream);
        wait_for(|| dropped.lock().unwrap().is_some());
        assert_eq!(dropped.lock().unwrap().as_deref(), Some("test-audio-keep"));
    }

    /// A device call that never returns fails its caller at the deadline, every
    /// later caller at once, and what it opens late closes on the audio thread.
    #[tokio::test]
    async fn a_device_that_never_answers_fails_its_callers_and_holds_nothing() {
        let thread = AudioThread::spawn("test-audio-stuck").unwrap();
        let (release, held) = std_mpsc::channel::<()>();
        let dropped = Arc::new(Mutex::new(None));
        let probe = Probe(Arc::clone(&dropped));
        let short = Duration::from_millis(150);

        let started = Instant::now();
        let stuck = thread
            .run(short, move |streams| {
                let _ = held.recv();
                streams.keep(probe)
            })
            .await;
        assert_eq!(stuck.err().as_deref(), Some(NOT_RESPONDING));
        assert!(started.elapsed() < Duration::from_secs(2));
        std::thread::sleep(Duration::from_millis(30));

        let ran = Arc::new(AtomicBool::new(false));
        let later = Arc::clone(&ran);
        let started = Instant::now();
        let refused = thread.run_blocking(short, move |_| later.store(true, Ordering::SeqCst));
        assert_eq!(refused.err().as_deref(), Some(NOT_RESPONDING));
        assert!(started.elapsed() < short, "a stuck thread refuses at once");

        release.send(()).unwrap();
        wait_for(|| dropped.lock().unwrap().is_some());
        assert_eq!(
            dropped.lock().unwrap().as_deref(),
            Some("test-audio-stuck"),
            "the late stream closes where it was opened"
        );
        assert_eq!(thread.run(DEADLINE, |_| 7).await, Ok(7), "usable again");
        assert!(!ran.load(Ordering::SeqCst));
    }

    /// A job queued behind a slow one whose caller gave up is never run, so no
    /// device opens for a call that has moved on.
    #[tokio::test]
    async fn a_job_whose_caller_gave_up_never_runs() {
        let thread = AudioThread::spawn("test-audio-queue").unwrap();
        let (release, held) = std_mpsc::channel::<()>();
        let blocker = thread.inner.submit(DEADLINE, move |_| {
            let _ = held.recv();
        });
        assert!(blocker.is_ok());
        let ran = Arc::new(AtomicBool::new(false));
        let queued = Arc::clone(&ran);
        let waited = thread
            .run(Duration::from_millis(100), move |_| {
                queued.store(true, Ordering::SeqCst)
            })
            .await;
        assert_eq!(waited.err().as_deref(), Some(NOT_RESPONDING));

        let ran_blocking = Arc::new(AtomicBool::new(false));
        let queued = Arc::clone(&ran_blocking);
        let waited = thread.run_blocking(Duration::from_millis(100), move |_| {
            queued.store(true, Ordering::SeqCst)
        });
        assert_eq!(waited.err().as_deref(), Some(NOT_RESPONDING));

        release.send(()).unwrap();
        assert_eq!(thread.run(DEADLINE, |_| ()).await, Ok(()));
        assert!(!ran.load(Ordering::SeqCst));
        assert!(!ran_blocking.load(Ordering::SeqCst));
    }

    #[tokio::test]
    async fn a_panicking_backend_fails_only_its_caller() {
        let thread = AudioThread::spawn("test-audio-panic").unwrap();
        let failed = thread.run(DEADLINE, |_| -> u8 { panic!("backend") }).await;
        assert_eq!(failed.err().as_deref(), Some(STOPPED));
        assert_eq!(thread.run(DEADLINE, |_| 1).await, Ok(1));
    }
}
