use crate::capture::{self, CaptureMessage, ProbeRows};
use crate::il2cpp::{Api, Class, Error as Il2CppError, FieldInfo, Object};
use crate::operations;
use crate::scheduler::{ConnectionId, Next, Scheduler, Waiting};
use mechcore_mcfr::{AbortReason, FrameHeader, FrameSink, McfrWriter, Producer};
use mechcore_protocol::{
    Admission, Claim, EVICTED_CODE, GAME_STOPPED_CODE, GameIdentity, Hello, Leaving, MAX_LEVEL,
    MAX_WATCH_ENTRY_TIMEOUT_SECONDS, MAX_WATCH_SCENE_WAIT_SECONDS, Operation, PROTOCOL,
    ProbeChannel, ProbeWriter, Queued, RecordReplayRoundArguments, RecordWatchReplayArguments,
    Refused, Request, Response, Started, sidecar_dir_for_recording,
};
use serde_json::Value;
use std::collections::BTreeMap;
use std::env;
use std::ffi::{CString, c_void};
use std::fs;
use std::io::{self, BufRead, BufReader, Read, Write};
use std::ops::ControlFlow;
use std::os::fd::AsRawFd;
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::{FileTypeExt, MetadataExt, PermissionsExt};
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU8, Ordering};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, OnceLock, PoisonError};
use std::thread;
use std::time::{Duration, Instant};

const SOCKET_ENV: &str = "MECHCORE_ADAPTER_SOCKET";
/// Seconds a game waits for its next client before it quits itself. `mechcore`
/// sets it on the games it launches; a game started any other way waits for
/// ever.
const LINGER_ENV: &str = "MECHCORE_ADAPTER_LINGER_SECONDS";
/// How long a game that asked Unity to quit is given to exit before the
/// Adapter ends the process itself.
const QUIT_GRACE: Duration = Duration::from_secs(30);
const MAX_MESSAGE_BYTES: usize = 1024 * 1024;
/// How long a new connection has to state its level.
const CLAIM_DEADLINE: Duration = Duration::from_secs(3);
/// How long a write to a client may block before the client is given up on.
const WRITE_TIMEOUT: Duration = Duration::from_secs(30);
/// How often the game is asked its status while it is free, which is what a
/// client that does not hold it is told.
const STATUS_INTERVAL: Duration = Duration::from_secs(1);
/// How long the free game sleeps when nothing wakes it.
const WAKE_INTERVAL: Duration = Duration::from_millis(250);
const MENU_POLL_INTERVAL: Duration = Duration::from_millis(50);
const MENU_STABLE_SAMPLES: usize = 3;
const RECORDING_TIMEOUT: Duration = Duration::from_secs(175);
const RECORDING_POLL_INTERVAL: Duration = Duration::from_millis(5);
const REPLAY_LOAD_TIMEOUT: Duration = Duration::from_secs(60);
const WATCH_LIST_REFRESH_INTERVAL: Duration = Duration::from_secs(5);
const WATCH_LIST_SETTLE_TIME: Duration = Duration::from_secs(1);

#[derive(Debug)]
pub enum RuntimeError {
    Il2Cpp(Il2CppError),
    Io(io::Error),
    Configuration(String),
}

impl std::fmt::Display for RuntimeError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Il2Cpp(error) => error.fmt(f),
            Self::Io(error) => error.fmt(f),
            Self::Configuration(error) => f.write_str(error),
        }
    }
}

impl From<Il2CppError> for RuntimeError {
    fn from(value: Il2CppError) -> Self {
        Self::Il2Cpp(value)
    }
}

impl From<io::Error> for RuntimeError {
    fn from(value: io::Error) -> Self {
        Self::Io(value)
    }
}

pub struct Runtime {
    pub api: Api,
    pub match_current: *mut FieldInfo,
    pub fight_current: *mut FieldInfo,
    pub scene_manager_class: *mut Class,
    pub scene_class: *mut Class,
}

impl Runtime {
    fn load(api: Api) -> Result<Self, RuntimeError> {
        let match_class = api.class("GRClient.dll", "GameRiver.Client", "MatchClient")?;
        let match_current = api.field(match_class, "<Current>k__BackingField")?;
        let fight_class = api.class("GRFight.dll", "GameRiver.Fight", "FightController")?;
        let fight_current = api.field(fight_class, "<Current>k__BackingField")?;
        let scene_manager_class = api.class(
            "UnityEngine.CoreModule.dll",
            "UnityEngine.SceneManagement",
            "SceneManager",
        )?;
        let scene_class = api.class(
            "UnityEngine.CoreModule.dll",
            "UnityEngine.SceneManagement",
            "Scene",
        )?;
        Ok(Self {
            api,
            match_current,
            fight_current,
            scene_manager_class,
            scene_class,
        })
    }

    pub fn current_match(&self) -> *mut Object {
        self.api.static_object(self.match_current)
    }

    pub fn current_fight(&self) -> *mut Object {
        self.api.static_object(self.fight_current)
    }

    pub fn active_scene_name(&self) -> Result<String, Il2CppError> {
        let scene = self
            .api
            .invoke_static(self.scene_manager_class, "GetActiveScene", &mut [])?;
        let this = self.api.unboxed_this(scene)?;
        let method = self.api.method(self.scene_class, "get_name", 0)?;
        let name = self.api.invoke_raw(method, this, &mut [])?;
        self.api.string_to_rust(name.cast())
    }
}

struct MainInvocation {
    runtime: *mut Runtime,
    request: *const Request,
    request_id: u64,
    action: MainAction,
    response: Option<Response<Value>>,
}

#[derive(Clone)]
enum MainAction {
    Public,
    Internal(operations::InternalOperation),
}

struct RuntimeLoadInvocation {
    api: Api,
    result: Option<Result<Box<Runtime>, RuntimeError>>,
}

struct ReplayFightInvocation {
    runtime: *mut Runtime,
    request_id: u64,
    path: *const PathBuf,
    round: i32,
    response: Option<Response<Value>>,
}

#[cfg(target_os = "macos")]
extern "C" fn load_runtime_on_main(context: *mut c_void) {
    // SAFETY: dispatch_sync_f invokes this callback before returning, while the
    // stack-owned invocation remains alive.
    let invocation = unsafe { &mut *context.cast::<RuntimeLoadInvocation>() };
    #[cfg(all(target_os = "macos", target_arch = "aarch64"))]
    if let Err(error) = crate::headless::skip_the_resolution_check(invocation.api) {
        eprintln!("mechcore-adapter: {error}");
    }
    #[cfg(all(target_os = "macos", target_arch = "aarch64"))]
    if let Err(error) = crate::watch::initialize(invocation.api) {
        eprintln!("mechcore-adapter: {error}");
    }
    #[cfg(all(target_os = "macos", target_arch = "aarch64"))]
    if let Err(error) = crate::tournament::initialize(invocation.api) {
        eprintln!("mechcore-adapter: {error}");
    }
    invocation.result = Some(Runtime::load(invocation.api).map(|runtime| {
        let mut runtime = Box::new(runtime);
        capture::initialize(&mut runtime);
        runtime
    }));
}

extern "C" fn fight_replay_on_main(context: *mut c_void) {
    // SAFETY: dispatch_sync_f invokes this callback before returning, while the
    // stack-owned invocation, runtime and path remain alive.
    let invocation = unsafe { &mut *context.cast::<ReplayFightInvocation>() };
    // SAFETY: the recording that started this fight leaves the runtime alone
    // until it has joined the fight's thread, so only a shared view exists.
    let runtime = unsafe { &*invocation.runtime };
    let path = unsafe { &*invocation.path };
    invocation.response = Some(operations::fight_replay(
        runtime,
        invocation.request_id,
        path,
        invocation.round,
    ));
}

extern "C" fn invoke_on_main(context: *mut c_void) {
    // SAFETY: dispatch_sync_f invokes this callback before returning, while the
    // stack-owned invocation, runtime and request remain alive.
    let invocation = unsafe { &mut *context.cast::<MainInvocation>() };
    // SAFETY: pointers are supplied by execute_action_on_main and remain valid
    // for the synchronous callback duration of the action that uses them.
    let runtime = unsafe { &mut *invocation.runtime };
    invocation.response = Some(match invocation.action.clone() {
        MainAction::Public => {
            // SAFETY: public actions always carry their live wire request.
            let request = unsafe { &*invocation.request };
            operations::execute(runtime, request)
        }
        MainAction::Internal(operation) => {
            operations::execute_internal(runtime, invocation.request_id, operation)
        }
    });
}

#[cfg(target_os = "macos")]
unsafe extern "C" {
    static _dispatch_main_q: c_void;
    fn dispatch_sync_f(queue: *mut c_void, context: *mut c_void, work: extern "C" fn(*mut c_void));
}

fn execute_on_main(runtime: &mut Runtime, request: &Request) -> Response<Value> {
    execute_action_on_main(runtime, Some(request), request.id, MainAction::Public)
}

pub(crate) fn execute_internal_on_main(
    runtime: &mut Runtime,
    request_id: u64,
    operation: operations::InternalOperation,
) -> Response<Value> {
    execute_action_on_main(runtime, None, request_id, MainAction::Internal(operation))
}

/// The runtime's address, carried to the thread that hands a fight to the
/// main thread.
struct RuntimeAddress(*mut Runtime);

// SAFETY: the address is dereferenced only on the main thread, inside the
// synchronous dispatch, while the recording that started the fight leaves the
// runtime alone until the fight's thread has been joined.
unsafe impl Send for RuntimeAddress {}

impl RuntimeAddress {
    const fn get(self) -> *mut Runtime {
        self.0
    }
}

/// Fights replay round `round` on the main thread from a thread of its own,
/// so the caller can read the capture while it runs. The caller joins the
/// returned thread before it uses the runtime again.
fn start_replay_fight(
    runtime: *mut Runtime,
    request_id: u64,
    path: PathBuf,
    round: i32,
) -> thread::JoinHandle<Response<Value>> {
    let address = RuntimeAddress(runtime);
    thread::spawn(move || {
        let mut invocation = ReplayFightInvocation {
            runtime: address.get(),
            request_id,
            path: &raw const path,
            round,
            response: None,
        };
        #[cfg(target_os = "macos")]
        {
            // SAFETY: queue is the process main queue and the callback/context
            // obey dispatch_sync_f's synchronous lifetime contract.
            unsafe {
                dispatch_sync_f(
                    (&raw const _dispatch_main_q).cast_mut(),
                    std::ptr::from_mut(&mut invocation).cast(),
                    fight_replay_on_main,
                );
            }
        }
        #[cfg(not(target_os = "macos"))]
        fight_replay_on_main(std::ptr::from_mut(&mut invocation).cast());

        invocation.response.unwrap_or_else(|| {
            Response::failure(
                request_id,
                "main_thread_dispatch_failed",
                "main-thread replay fight returned no response",
            )
        })
    })
}

fn execute_action_on_main(
    runtime: &mut Runtime,
    request: Option<&Request>,
    request_id: u64,
    action: MainAction,
) -> Response<Value> {
    let mut invocation = MainInvocation {
        runtime,
        request: request.map_or(std::ptr::null(), std::ptr::from_ref),
        request_id,
        action,
        response: None,
    };
    #[cfg(target_os = "macos")]
    {
        // SAFETY: queue is the process main queue and the callback/context obey
        // dispatch_sync_f's synchronous lifetime contract.
        unsafe {
            dispatch_sync_f(
                (&raw const _dispatch_main_q).cast_mut(),
                std::ptr::from_mut(&mut invocation).cast(),
                invoke_on_main,
            );
        }
    }
    #[cfg(not(target_os = "macos"))]
    invoke_on_main(std::ptr::from_mut(&mut invocation).cast());

    invocation.response.unwrap_or_else(|| {
        Response::failure(
            request_id,
            "main_thread_dispatch_failed",
            "main-thread callback returned no response",
        )
    })
}

fn load_runtime_on_main_thread(api: Api) -> Result<Box<Runtime>, RuntimeError> {
    let mut invocation = RuntimeLoadInvocation { api, result: None };
    #[cfg(target_os = "macos")]
    {
        // SAFETY: the callback and context obey dispatch_sync_f's synchronous
        // lifetime contract. The main queue cannot execute this callback until
        // the main-thread IL2CPP initialization that exposed the symbols returns.
        unsafe {
            dispatch_sync_f(
                (&raw const _dispatch_main_q).cast_mut(),
                std::ptr::from_mut(&mut invocation).cast(),
                load_runtime_on_main,
            );
        }
    }
    #[cfg(not(target_os = "macos"))]
    {
        let _thread = api.attach()?;
        invocation.result = Some(Runtime::load(api).map(|runtime| {
            let mut runtime = Box::new(runtime);
            capture::initialize(&mut runtime);
            runtime
        }));
    }

    invocation.result.unwrap_or_else(|| {
        Err(RuntimeError::Configuration(
            "main-thread runtime initialization returned no result".into(),
        ))
    })
}

pub fn worker() {
    if let Err(error) = run() {
        eprintln!("mechcore-adapter: {error}");
    }
}

/// What the sockets and the game share: the line, and how to reach whoever is
/// in it.
struct Shared {
    state: Mutex<State>,
    wake: Condvar,
}

struct State {
    scheduler: Scheduler,
    writers: BTreeMap<ConnectionId, Writer>,
    /// What the game last answered `status`, which is what a client that does
    /// not hold the game is told.
    status: Value,
    /// Who asked `quit_game`, and with which request.
    stopping: Option<(ConnectionId, u64)>,
    /// An abandoned watch left the game in a match scene: the game owes the
    /// next turn a main menu.
    scene_left: bool,
    /// When the game was last asked its status.
    status_read: Option<Instant>,
}

type Writer = Arc<Mutex<UnixStream>>;

impl Shared {
    fn lock(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

/// What the game does next, decided under the lock and done outside it.
enum Work {
    Run(Waiting, Option<Writer>),
    Stop {
        asker: Option<Writer>,
        request_id: u64,
        cancelled: Vec<(Option<Writer>, u64)>,
    },
    ReturnToMenu,
    ReadStatus,
    Quit(Duration),
}

fn run() -> Result<(), RuntimeError> {
    let api = loop {
        // SAFETY: failure is handled and retried until GameAssembly has loaded.
        match unsafe { Api::load() } {
            Ok(api) => break api,
            Err(Il2CppError::MissingExport(_)) => thread::sleep(Duration::from_millis(100)),
            Err(error) => return Err(error.into()),
        }
    };
    let mut runtime = load_runtime_on_main_thread(api)?;
    let linger = linger()?;
    let identity = GameIdentity {
        adapter: adapter_digest()?,
        headless: crate::headless::without_graphics(),
        offline: crate::offline::sandboxed(),
        linger_seconds: linger.map(|linger| linger.as_secs()),
    };
    let endpoint = socket_path()?;
    let listener = bind_listener(&endpoint)?;
    arm_endpoint_cleanup(&endpoint);
    let _cleanup = SocketCleanup(endpoint);

    let shared = Arc::new(Shared {
        state: Mutex::new(State {
            scheduler: Scheduler::new(Instant::now()),
            writers: BTreeMap::new(),
            status: serde_json::json!({"status": "unknown"}),
            stopping: None,
            scene_left: false,
            status_read: None,
        }),
        wake: Condvar::new(),
    });
    thread::spawn({
        let shared = Arc::clone(&shared);
        move || greet_clients(&listener, &shared, &identity)
    });

    loop {
        match next_work(&shared, linger) {
            Work::Run(waiting, writer) => serve(&mut runtime, &shared, &waiting, writer.as_ref()),
            Work::Stop {
                asker,
                request_id,
                cancelled,
            } => {
                for (writer, id) in cancelled {
                    answer(
                        writer.as_ref(),
                        &Response::<Value>::failure(id, GAME_STOPPED_CODE, STOPPED_MESSAGE),
                    );
                }
                quit(
                    &mut runtime,
                    asker.as_ref(),
                    request_id,
                    "quit_game was asked",
                );
            }
            Work::ReturnToMenu => {
                if let Err(response) = return_to_main_menu(&mut runtime, 0) {
                    let detail = response
                        .error
                        .as_ref()
                        .map_or("unknown error", |error| error.message.as_str());
                    eprintln!(
                        "mechcore-adapter: cannot reach the main menu for the next turn: {detail}"
                    );
                }
            }
            Work::ReadStatus => {
                let status = execute_on_main(&mut runtime, &status_request());
                let mut state = shared.lock();
                if let Some(status) = status.result {
                    if status.get("status").and_then(Value::as_str) == Some("main_menu") {
                        state.scheduler.ready = true;
                    }
                    state.status = status;
                }
                state.status_read = Some(Instant::now());
            }
            Work::Quit(linger) => quit(
                &mut runtime,
                None,
                0,
                &format!("no client for {}s", linger.as_secs()),
            ),
        }
        shared.wake.notify_all();
    }
}

/// Wait until the game has something to do, and take it.
fn next_work(shared: &Shared, linger: Option<Duration>) -> Work {
    let mut state = shared.lock();
    loop {
        let now = Instant::now();
        if let Some((asker, request_id)) = state.stopping {
            let cancelled = state
                .scheduler
                .drain()
                .into_iter()
                .map(|(connection, id)| (state.writers.get(&connection).cloned(), id))
                .collect();
            return Work::Stop {
                asker: state.writers.get(&asker).cloned(),
                request_id,
                cancelled,
            };
        }
        if state.scene_left {
            state.scene_left = false;
            ABANDON.store(KEEP, Ordering::SeqCst);
            return Work::ReturnToMenu;
        }
        if state
            .status_read
            .is_none_or(|read| now.duration_since(read) >= STATUS_INTERVAL)
        {
            return Work::ReadStatus;
        }
        match state.scheduler.next(now) {
            Next::Run(waiting) => {
                // Whatever abandoned the last request is not this one's.
                ABANDON.store(KEEP, Ordering::SeqCst);
                let writer = state.writers.get(&waiting.connection).cloned();
                return Work::Run(waiting, writer);
            }
            Next::Wait => {}
        }
        if let Some(linger) = linger
            && state
                .scheduler
                .idle_for(now)
                .is_some_and(|idle| idle >= linger)
        {
            // Under the lock, so that no claim is greeted by a game that is
            // about to go: the greeter reads this flag under the same lock.
            QUITTING.store(true, Ordering::SeqCst);
            return Work::Quit(linger);
        }
        state = shared
            .wake
            .wait_timeout(state, WAKE_INTERVAL)
            .unwrap_or_else(PoisonError::into_inner)
            .0;
    }
}

/// Run one request that waited for its turn, and answer it.
fn serve(runtime: &mut Runtime, shared: &Shared, waiting: &Waiting, writer: Option<&Writer>) {
    let request = &waiting.request;
    answer(writer, &Started::current(request.id));
    let response = match request.operation {
        Operation::RecordReplayRound => execute_replay_recording_series(runtime, request),
        Operation::RecordWatchReplay => execute_watch_replay_series(runtime, request),
        Operation::Tournament => crate::tournament::execute(runtime, request),
        _ => execute_on_main(runtime, request),
    };
    let abandoned_watch = request.operation == Operation::RecordWatchReplay && abandoned(&response);
    answer(writer, &response);
    let mut state = shared.lock();
    state.scheduler.finish(response.ok, Instant::now());
    if abandoned_watch {
        state.scene_left = true;
    }
    // The next bystander is told what the game is now, not before this turn.
    state.status_read = None;
}

/// Write to a client, if it is still there to read it. A client that has
/// gone is found out by its reader, which closes it.
fn answer(writer: Option<&Writer>, message: &impl serde::Serialize) {
    if let Some(writer) = writer {
        let mut stream = writer.lock().unwrap_or_else(PoisonError::into_inner);
        if let Err(error) = write_json_line(&mut stream, message) {
            eprintln!("mechcore-adapter: cannot answer a client: {error}");
        }
    }
}

fn status_request() -> Request {
    Request {
        id: 0,
        operation: Operation::Status,
        arguments: serde_json::json!({}),
    }
}

/// How long this game waits for its next client, from [`LINGER_ENV`].
fn linger() -> Result<Option<Duration>, RuntimeError> {
    let Some(value) = env::var_os(LINGER_ENV) else {
        return Ok(None);
    };
    value
        .to_str()
        .and_then(|value| value.parse::<u64>().ok())
        .filter(|seconds| *seconds > 0)
        .map(|seconds| Some(Duration::from_secs(seconds)))
        .ok_or_else(|| {
            RuntimeError::Configuration(format!(
                "{LINGER_ENV} must be a positive number of seconds"
            ))
        })
}

/// BLAKE3 of the library this code was loaded from.
///
/// The file is read once, as the Adapter starts: a build that replaces it
/// afterwards is exactly what the digest has to tell apart.
fn adapter_digest() -> Result<String, RuntimeError> {
    let mut info = libc::Dl_info {
        dli_fname: std::ptr::null(),
        dli_fbase: std::ptr::null_mut(),
        dli_sname: std::ptr::null(),
        dli_saddr: std::ptr::null_mut(),
    };
    // SAFETY: dladdr only reads the loader's image list, and `info` is a
    // valid out-parameter for the call.
    let found = unsafe { libc::dladdr(adapter_digest as *const c_void, &raw mut info) };
    if found == 0 || info.dli_fname.is_null() {
        return Err(RuntimeError::Configuration(
            "cannot find the Adapter library's own path".into(),
        ));
    }
    // SAFETY: the loader returns a NUL-terminated path that lives as long as
    // the image, which is the process.
    let path = unsafe { std::ffi::CStr::from_ptr(info.dli_fname) };
    let bytes = fs::read(Path::new(std::ffi::OsStr::from_bytes(path.to_bytes())))?;
    Ok(blake3::hash(&bytes).to_hex().to_string())
}

/// End the game: a lingering one nobody wanted, or any one `quit_game` was
/// asked of.
///
/// Unity is asked to quit from the main menu. The process is ended here only
/// if that does not happen, so that a game whose main thread no longer answers
/// still goes away. Every claim from here on is told the game is leaving.
fn quit(runtime: &mut Runtime, asker: Option<&Writer>, request_id: u64, why: &str) -> ! {
    QUITTING.store(true, Ordering::SeqCst);
    eprintln!("mechcore-adapter: {why}; quitting");
    // Whatever stopped the last request has done so; leaving the match on
    // the way out is not to be stopped by it too.
    ABANDON.store(KEEP, Ordering::SeqCst);
    let quit = Request {
        id: request_id,
        operation: Operation::QuitGame,
        arguments: serde_json::json!({}),
    };
    let response = match return_to_main_menu(runtime, request_id) {
        Ok(_) => execute_on_main(runtime, &quit),
        Err(response) => response,
    };
    if let Some(error) = &response.error {
        eprintln!("mechcore-adapter: cannot quit the game: {}", error.message);
    }
    answer(asker, &response);
    thread::sleep(QUIT_GRACE);
    eprintln!(
        "mechcore-adapter: the game did not exit within {}s; ending it",
        QUIT_GRACE.as_secs()
    );
    std::process::exit(1);
}

/// Accepts connections and greets every claim.
///
/// Answering here, rather than leaving a connection in the backlog, keeps
/// readiness a protocol fact: a client that is not greeted within its deadline
/// is talking to an adapter that stopped answering, not one that is busy.
fn greet_clients(listener: &UnixListener, shared: &Arc<Shared>, identity: &GameIdentity) {
    let mut next_id: ConnectionId = 0;
    for stream in listener.incoming() {
        let mut stream = match stream {
            Ok(stream) => stream,
            Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
            Err(error) => {
                eprintln!("mechcore-adapter: accept failed: {error}");
                return;
            }
        };
        if let Err(error) = verify_peer(&stream) {
            eprintln!("mechcore-adapter: rejected peer: {error}");
            continue;
        }
        let claim = match read_claim(&mut stream) {
            Ok(claim) => claim,
            Err(error) => {
                eprintln!("mechcore-adapter: rejected claim: {error}");
                continue;
            }
        };
        let greeted = (|| {
            stream.set_read_timeout(None)?;
            stream.set_write_timeout(Some(WRITE_TIMEOUT))?;
            let writer = Arc::new(Mutex::new(stream.try_clone()?));
            let mut state = shared.lock();
            // A game that is quitting is on its way to every claim alike:
            // each is told to wait, and finds the game gone.
            if QUITTING.load(Ordering::SeqCst) {
                drop(state);
                write_json_line(&mut stream, &Leaving::current())?;
                return Ok(None);
            }
            write_json_line(&mut stream, &Hello::current(identity.clone()))?;
            next_id += 1;
            state.scheduler.connect(next_id, claim.client, claim.level);
            state.writers.insert(next_id, writer);
            Ok::<_, io::Error>(Some(next_id))
        })();
        match greeted {
            Ok(Some(id)) => {
                let shared = Arc::clone(shared);
                thread::spawn(move || read_requests(id, stream, &shared));
            }
            Ok(None) => {}
            Err(error) => eprintln!("mechcore-adapter: cannot greet a client: {error}"),
        }
    }
}

/// Read the claim that opens a connection.
///
/// The claim arrives before the greeting because the greeting is the answer to
/// it. A client that says nothing is dropped rather than served: an
/// unidentified client cannot be ranked or given turns.
fn read_claim(stream: &mut UnixStream) -> io::Result<Claim> {
    stream.set_read_timeout(Some(CLAIM_DEADLINE))?;
    let mut line = String::new();
    {
        let mut reader = BufReader::new(&*stream).take(MAX_MESSAGE_BYTES as u64);
        if reader.read_line(&mut line)? == 0 {
            return Err(io::Error::new(
                io::ErrorKind::UnexpectedEof,
                "client closed before claiming a level",
            ));
        }
    }
    let refuse = |reason: &str| {
        let mut answer = stream.try_clone()?;
        write_json_line(&mut answer, &Refused::current(reason))?;
        Err(io::Error::new(
            io::ErrorKind::InvalidData,
            reason.to_owned(),
        ))
    };
    let Ok(claim) = serde_json::from_str::<Claim>(&line) else {
        return refuse("first message must be a claim");
    };
    if claim.kind != "claim" || claim.protocol != PROTOCOL {
        return refuse("claim protocol mismatch");
    }
    if claim.level > MAX_LEVEL {
        return refuse("claim level is above the highest run level");
    }
    if claim.client.is_empty() {
        return refuse("claim names no client");
    }
    Ok(claim)
}

/// Read one client's requests until it goes, then take it out of the line.
fn read_requests(id: ConnectionId, stream: UnixStream, shared: &Shared) {
    let mut reader = BufReader::new(stream);
    let mut bytes = Vec::new();
    loop {
        bytes.clear();
        match reader
            .by_ref()
            .take(MAX_MESSAGE_BYTES as u64 + 1)
            .read_until(b'\n', &mut bytes)
        {
            Ok(0) | Err(_) => break,
            Ok(_) => {}
        }
        if bytes.len() > MAX_MESSAGE_BYTES || !bytes.ends_with(b"\n") {
            break;
        }
        match serde_json::from_slice::<Request>(&bytes) {
            Ok(request) => admit(id, request, shared),
            Err(error) => {
                let writer = shared.lock().writers.get(&id).cloned();
                answer(
                    writer.as_ref(),
                    &Response::<Value>::failure(0, "invalid_request", error.to_string()),
                );
            }
        }
    }
    let mut state = shared.lock();
    state.writers.remove(&id);
    if state.scheduler.close(id, Instant::now()) {
        ABANDON.store(DISCONNECTED, Ordering::SeqCst);
    }
    drop(state);
    shared.wake.notify_all();
}

/// Answer a request at once, or put it in line for its turn.
fn admit(id: ConnectionId, request: Request, shared: &Shared) {
    let mut state = shared.lock();
    let writer = state.writers.get(&id).cloned();
    let request_id = request.id;
    let refuse = |code: &str, message: &str| {
        answer(
            writer.as_ref(),
            &Response::<Value>::failure(request_id, code, message),
        );
    };
    if state.stopping.is_some() && request.operation.admission() != Admission::Immediate {
        return refuse(GAME_STOPPED_CODE, STOPPED_MESSAGE);
    }
    match request.operation {
        Operation::QuitGame => {
            if state.stopping.is_none() {
                state.stopping = Some((id, request.id));
                ABANDON.store(STOPPED, Ordering::SeqCst);
            }
        }
        // Answered at once from the cached game status alongside the live queue
        // snapshot; asking the game itself would wait for somebody else's turn.
        Operation::Status => {
            let mut status = state.status.clone();
            match serde_json::to_value(state.scheduler.snapshot(Instant::now())) {
                Ok(queue) => status["queue"] = queue,
                Err(error) => {
                    return refuse(
                        "internal_error",
                        &format!("cannot serialize queue: {error}"),
                    );
                }
            }
            answer(writer.as_ref(), &Response::success(request.id, status));
        }
        Operation::RecordReplayRound
        | Operation::RecordWatchReplay
        | Operation::Tournament
        | Operation::QuitMatch => {
            let position = state.scheduler.enqueue(id, request, Instant::now());
            answer(writer.as_ref(), &Queued::current(request_id, position));
            if let Some(level) = state.scheduler.outranks_running(id) {
                ABANDON_LEVEL.store(level, Ordering::SeqCst);
                ABANDON.store(OUTRANKED, Ordering::SeqCst);
            }
        }
    }
    drop(state);
    shared.wake.notify_all();
}

fn socket_path() -> Result<PathBuf, RuntimeError> {
    let configured = env::var_os(SOCKET_ENV).map(PathBuf::from);
    // SAFETY: geteuid has no preconditions.
    let uid = unsafe { libc::geteuid() };
    let path =
        configured.unwrap_or_else(|| PathBuf::from(format!("/tmp/mechcore-adapter-{uid}.sock")));
    if !path.is_absolute() {
        return Err(RuntimeError::Configuration(format!(
            "{SOCKET_ENV} must be absolute"
        )));
    }
    if path.as_os_str().as_encoded_bytes().len() > 100 {
        return Err(RuntimeError::Configuration(
            "Unix socket path exceeds 100 bytes".into(),
        ));
    }
    Ok(path)
}

fn bind_listener(path: &Path) -> Result<UnixListener, RuntimeError> {
    if let Ok(metadata) = fs::symlink_metadata(path) {
        if !metadata.file_type().is_socket() {
            return Err(RuntimeError::Configuration(format!(
                "refusing to replace non-socket endpoint {}",
                path.display()
            )));
        }
        // SAFETY: geteuid has no preconditions.
        if metadata.uid() != unsafe { libc::geteuid() } {
            return Err(RuntimeError::Configuration(format!(
                "refusing to replace socket owned by another uid: {}",
                path.display()
            )));
        }
        if UnixStream::connect(path).is_ok() {
            return Err(RuntimeError::Configuration(format!(
                "adapter endpoint is already live: {}",
                path.display()
            )));
        }
        fs::remove_file(path)?;
    }
    let listener = UnixListener::bind(path)?;
    fs::set_permissions(path, fs::Permissions::from_mode(0o600))?;
    Ok(listener)
}

/// Enter a later-round watch scene, export its available replay, and leave.
/// Selection, native serialization and cleanup own one adapter turn throughout.
#[allow(clippy::too_many_lines)]
fn execute_watch_replay_series(runtime: &mut Runtime, request: &Request) -> Response<Value> {
    if crate::offline::sandboxed() {
        return Response::failure(
            request.id,
            "invalid_game_state",
            "record_watch_replay needs an online game; launch it with the network to watch",
        );
    }
    let arguments: RecordWatchReplayArguments =
        match serde_json::from_value(request.arguments.clone()) {
            Ok(arguments) => arguments,
            Err(error) => {
                return Response::failure(request.id, "invalid_arguments", error.to_string());
            }
        };
    if !(1..=MAX_WATCH_SCENE_WAIT_SECONDS).contains(&arguments.wait_for_scene_seconds)
        || !(1..=MAX_WATCH_ENTRY_TIMEOUT_SECONDS).contains(&arguments.entry_timeout_seconds)
    {
        return Response::failure(
            request.id,
            "invalid_arguments",
            "watch time budgets are out of range",
        );
    }
    let directory = &arguments.output_dir;
    if !directory.is_absolute() || !directory.is_dir() {
        return Response::failure(
            request.id,
            "invalid_arguments",
            "output_dir must be an existing absolute directory",
        );
    }
    let mut visits = match crate::watch::Visits::load(directory) {
        Ok(visits) => visits,
        Err(error) => return Response::failure(request.id, "watch_history_io", error),
    };
    let before = match successful_result(execute_internal_on_main(
        runtime,
        request.id,
        operations::InternalOperation::Status,
    )) {
        Ok(status) => status,
        Err(response) => return response,
    };
    if before.get("status").and_then(Value::as_str) != Some("main_menu") {
        return Response::failure(
            request.id,
            "invalid_game_state",
            format!("record_watch_replay requires main_menu: {before}"),
        );
    }
    let deadline = Instant::now() + Duration::from_secs(arguments.wait_for_scene_seconds);
    let mut last_selection = Value::Null;
    loop {
        if abandoning() {
            return abandoned_response(request.id);
        }
        if Instant::now() >= deadline {
            return Response::success(
                request.id,
                serde_json::json!({
                    "recorded": false, "skipped": true, "reason": "no_eligible_scene",
                    "scene": last_selection, "status": before,
                }),
            );
        }
        if let Err(response) = successful_result(execute_internal_on_main(
            runtime,
            request.id,
            operations::InternalOperation::RefreshWatchScenes,
        )) {
            return watch_response_after_cleanup(runtime, request.id, &response);
        }
        thread::sleep(
            WATCH_LIST_SETTLE_TIME.min(deadline.saturating_duration_since(Instant::now())),
        );
        if Instant::now() >= deadline {
            continue;
        }
        let selection = match successful_result(execute_internal_on_main(
            runtime,
            request.id,
            operations::InternalOperation::StartEligibleWatch(visits.clone()),
        )) {
            Ok(selection) => selection,
            Err(response) => return watch_response_after_cleanup(runtime, request.id, &response),
        };
        last_selection = selection.clone();
        if selection.get("started").and_then(Value::as_bool) != Some(true) {
            thread::sleep(
                WATCH_LIST_REFRESH_INTERVAL
                    .saturating_sub(WATCH_LIST_SETTLE_TIME)
                    .min(deadline.saturating_duration_since(Instant::now())),
            );
            continue;
        }
        let scene_id = selection
            .get("scene_id")
            .and_then(Value::as_i64)
            .and_then(|id| i32::try_from(id).ok())
            .expect("selected scene id");
        let entry_deadline =
            deadline.min(Instant::now() + Duration::from_secs(arguments.entry_timeout_seconds));
        let saved = collect_watch_cache(runtime, request.id, directory, entry_deadline);
        if saved.as_ref().err().is_some_and(abandoned) {
            // The scheduler owns cleanup on eviction. Remember this attempted entry too.
            let _ = visits.left(directory, scene_id);
            return saved.unwrap_err();
        }
        let cleanup = match return_to_main_menu(runtime, request.id) {
            Ok(status) => status,
            Err(response) => return response,
        };
        if let Err(error) = visits.left(directory, scene_id) {
            return Response::failure(request.id, "watch_history_io", error);
        }
        let mut result = match saved {
            Ok(result) => result,
            Err(response)
                if response
                    .error
                    .as_ref()
                    .is_some_and(|error| error.code == "operation_timeout") =>
            {
                serde_json::json!({"recorded": false, "skipped": true, "reason": "entry_timeout", "detail": response.error})
            }
            Err(response) => return response,
        };
        result["scene"] = selection;
        result["left_at_ms"] = serde_json::json!(crate::watch::now());
        result["cleanup"] = serde_json::json!({"match_exited": true});
        result["status"] = cleanup;
        return Response::success(request.id, result);
    }
}

fn collect_watch_cache(
    runtime: &mut Runtime,
    request_id: u64,
    directory: &Path,
    deadline: Instant,
) -> Result<Value, Response<Value>> {
    wait_status(
        runtime,
        request_id,
        &StatusWait {
            deadline,
            interval: MENU_POLL_INTERVAL,
            description: "watch match entry",
            stable_samples: 1,
        },
        abandoning,
        |status| {
            status.get("status").and_then(Value::as_str) == Some("spectating")
                && status.get("fight_ready").and_then(Value::as_bool) == Some(true)
        },
    )?;
    while Instant::now() < deadline {
        if abandoning() {
            return Err(abandoned_response(request_id));
        }
        let result = successful_result(execute_internal_on_main(
            runtime,
            request_id,
            operations::InternalOperation::SaveCurrentReplay(directory.to_path_buf()),
        ))?;
        if result.get("ready").and_then(Value::as_bool) == Some(true) {
            return Ok(result);
        }
        thread::sleep(MENU_POLL_INTERVAL);
    }
    Err(Response::failure(
        request_id,
        "operation_timeout",
        "watched replay cache did not become available",
    ))
}

/// Whether a failed wait stopped because the request was abandoned.
fn abandoned(response: &Response<Value>) -> bool {
    response.error.as_ref().is_some_and(|error| {
        [EVICTED_CODE, GAME_STOPPED_CODE, CANCELLED_CODE].contains(&error.code.as_str())
    })
}

fn abandoned_response(request_id: u64) -> Response<Value> {
    let (code, message) = abandonment();
    Response::failure(request_id, code, message)
}

fn watch_response_after_cleanup(
    runtime: &mut Runtime,
    request_id: u64,
    response: &Response<Value>,
) -> Response<Value> {
    let code = response.error.as_ref().map_or_else(
        || "record_watch_replay_failed".into(),
        |error| error.code.clone(),
    );
    let message = response.error.as_ref().map_or_else(
        || "record_watch_replay failed without an error body".into(),
        |error| error.message.clone(),
    );
    watch_failure_after_cleanup(runtime, request_id, &code, message)
}

fn watch_failure_after_cleanup(
    runtime: &mut Runtime,
    request_id: u64,
    code: &str,
    message: String,
) -> Response<Value> {
    match return_to_main_menu(runtime, request_id) {
        Ok(_) => Response::failure(request_id, code, message),
        Err(cleanup) => {
            let cleanup = cleanup
                .error
                .as_ref()
                .map_or("unknown cleanup error", |error| error.message.as_str());
            Response::failure(
                request_id,
                code,
                format!("{message}; watch cleanup also failed: {cleanup}"),
            )
        }
    }
}

/// Leave whatever match is running and settle at the main menu.
///
/// This is what the adapter owes its next client, and what an operation that
/// stopped early owes the game.
fn return_to_main_menu(runtime: &mut Runtime, request_id: u64) -> Result<Value, Response<Value>> {
    if runtime.current_match().is_null() {
        let status = successful_result(execute_internal_on_main(
            runtime,
            request_id,
            operations::InternalOperation::Status,
        ))?;
        if status.get("status").and_then(Value::as_str) == Some("main_menu") {
            return Ok(status);
        }
        return wait_menu_status(
            runtime,
            request_id,
            Instant::now() + REPLAY_LOAD_TIMEOUT,
            "main_menu after watch transition",
            MENU_STABLE_SAMPLES,
            |value| value.get("status").and_then(Value::as_str) == Some("main_menu"),
        );
    }
    let quit = Request {
        id: request_id,
        operation: Operation::QuitMatch,
        arguments: serde_json::json!({}),
    };
    successful_result(execute_on_main(runtime, &quit))?;
    wait_menu_status(
        runtime,
        request_id,
        Instant::now() + REPLAY_LOAD_TIMEOUT,
        "main_menu after watch exit",
        MENU_STABLE_SAMPLES,
        |value| value.get("status").and_then(Value::as_str) == Some("main_menu"),
    )
}

#[allow(clippy::too_many_lines)]
fn execute_replay_recording_series(runtime: &mut Runtime, request: &Request) -> Response<Value> {
    let arguments: RecordReplayRoundArguments =
        match serde_json::from_value(request.arguments.clone()) {
            Ok(arguments) => arguments,
            Err(error) => {
                return Response::failure(request.id, "invalid_arguments", error.to_string());
            }
        };
    if !arguments.grbr.is_absolute() {
        return Response::failure(
            request.id,
            "invalid_arguments",
            "record_replay_round grbr must be absolute",
        );
    }
    if arguments.grbr.extension().and_then(|value| value.to_str()) != Some("grbr") {
        return Response::failure(
            request.id,
            "invalid_arguments",
            "record_replay_round input must use the .grbr extension",
        );
    }
    if !arguments.grbr.is_file() {
        return Response::failure(
            request.id,
            "invalid_arguments",
            format!("replay file does not exist: {}", arguments.grbr.display()),
        );
    }
    if arguments.round < 1 {
        return Response::failure(
            request.id,
            "invalid_arguments",
            "record_replay_round round must be at least 1",
        );
    }
    if !arguments.output.is_absolute()
        || arguments
            .output
            .extension()
            .and_then(|value| value.to_str())
            != Some("mcfr")
        || arguments.output.symlink_metadata().is_ok()
    {
        return Response::failure(
            request.id,
            "invalid_arguments",
            "record_replay_round output must be a new absolute .mcfr path",
        );
    }
    if !arguments.probe.is_empty()
        && sidecar_dir_for_recording(&arguments.output)
            .symlink_metadata()
            .is_ok()
    {
        return Response::failure(
            request.id,
            "invalid_arguments",
            format!(
                "record_replay_round refuses to overwrite existing probe directory {}",
                sidecar_dir_for_recording(&arguments.output).display()
            ),
        );
    }
    let before = match successful_result(execute_internal_on_main(
        runtime,
        request.id,
        operations::InternalOperation::Status,
    )) {
        Ok(status) => status,
        Err(response) => return response,
    };
    if before.get("status").and_then(Value::as_str) != Some("main_menu") {
        return Response::failure(
            request.id,
            "invalid_game_state",
            format!("record_replay_round requires main_menu: {before}"),
        );
    }

    record_replay(runtime, request, &arguments)
}

fn record_replay(
    runtime: &mut Runtime,
    request: &Request,
    arguments: &RecordReplayRoundArguments,
) -> Response<Value> {
    if let Err(response) = successful_result(execute_internal_on_main(
        runtime,
        request.id,
        operations::InternalOperation::StartCapture {
            round: arguments.round,
            probes: capture::Probes::of(&arguments.probe),
        },
    )) {
        return response;
    }
    // A replay is fought on the main thread while this one writes the ticks
    // it captures, so the fight and the file overlap rather than one waiting
    // for the other. Until the fight returns, the main thread holds the
    // runtime, so everything below that uses it waits for the fight first.
    let fight = start_replay_fight(
        std::ptr::from_mut(runtime),
        request.id,
        arguments.grbr.clone(),
        arguments.round,
    );
    let drained = drain_recording(request, arguments, &fight);
    // A failed recording stops capturing before it waits for the fight, which
    // then runs out without being snapshotted.
    if let Drained::Failed(_, message) = &drained {
        capture::abort(message);
    }
    let fought = fight.join().unwrap_or_else(|_| {
        Response::failure(
            request.id,
            "main_thread_dispatch_failed",
            "the replay fight's thread panicked",
        )
    });
    // A replay that ran out of time can leave capture armed.
    stop_capture(runtime, request.id);
    if !fought.ok {
        if let Drained::Published {
            ref response,
            ref published_probes,
        } = drained
            && response.ok
        {
            remove_published(&arguments.output, published_probes.as_deref());
        }
        return fought;
    }
    match drained {
        Drained::Published { response, .. } => response,
        Drained::Failed(code, message) => Response::failure(request.id, code, message),
    }
}

/// How reading a capture into its recording ended.
enum Drained {
    Published {
        response: Response<Value>,
        /// The probe sidecar directory published by *this* capture, if any.
        /// Rollback only removes a probe directory that this capture published.
        published_probes: Option<PathBuf>,
    },
    /// A failure, which stopping the capture has still to follow.
    Failed(&'static str, String),
}

/// Aborts an active [`McfrWriter`] and optional [`ProbeWriter`] cleanly so
/// uncommitted temporary archives and probe staging directories are discarded
/// without publishing partial output.
fn abort_writers(
    writer: &mut Option<McfrWriter>,
    probes: &mut Option<ProbeWriter>,
    reason: AbortReason,
) {
    if let Some(active) = writer.take() {
        active.on_abort(reason);
    }
    if let Some(active_probes) = probes.take() {
        active_probes.abort();
    }
}

/// Reads a capture's ticks into its recording via [`FrameSink`] (and optional
/// sidecar [`ProbeWriter`]) until both the terminal tick and out-of-order
/// settlement converge and publish the archive.
/// It never touches the runtime, which a replay's fight may be holding on the
/// main thread meanwhile.
#[allow(clippy::too_many_lines)] // One message loop, each arm short.
fn drain_recording(
    request: &Request,
    arguments: &RecordReplayRoundArguments,
    fight: &thread::JoinHandle<Response<Value>>,
) -> Drained {
    let deadline = Instant::now() + RECORDING_TIMEOUT;
    let mut pending = None;
    let mut writer: Option<McfrWriter> = None;
    let mut probe_writer: Option<ProbeWriter> = None;
    let mut game_build_seen: Option<String> = None;
    let mut initial_state_written = false;
    let mut recorded_tick = 0_u32;
    let mut settlement = None;
    let mut terminal_seen = false;
    loop {
        // Stop collecting ticks as soon as the capture is abandoned.
        if abandoning() {
            let (code, message) = abandonment();
            let reason = if code == EVICTED_CODE {
                AbortReason::Evicted
            } else {
                AbortReason::Cancelled
            };
            abort_writers(&mut writer, &mut probe_writer, reason);
            return Drained::Failed(code, message);
        }
        if Instant::now() >= deadline {
            let message = "recording timed out before fighting-to-over boundary".to_owned();
            abort_writers(
                &mut writer,
                &mut probe_writer,
                AbortReason::ProducerFailed(message.clone()),
            );
            return Drained::Failed("operation_timeout", message);
        }
        let message = pending.take().or_else(capture::poll);
        let finished = match message {
            Some(CaptureMessage::Initial {
                game_build,
                context,
                layout,
            }) => {
                if writer.is_some() {
                    let message = "capture emitted more than one recording header".to_owned();
                    abort_writers(
                        &mut writer,
                        &mut probe_writer,
                        AbortReason::ProducerFailed(message.clone()),
                    );
                    return Drained::Failed("capture_failed", message);
                }
                let catalog = match crate::capture::adapter_catalog() {
                    Ok(catalog) => catalog,
                    Err(error) => return Drained::Failed("mcfr_error", error),
                };
                let mut created = McfrWriter::for_archive(&arguments.output, Arc::clone(catalog));
                let header = FrameHeader {
                    producer: Producer::Game,
                    game_build: game_build.clone(),
                    pack_fingerprint: Some(catalog.fingerprint.clone()),
                    context,
                    layout,
                };
                if let Err(error) = created.on_start(&header) {
                    created.on_abort(AbortReason::ProducerFailed(error.to_string()));
                    return Drained::Failed("mcfr_error", error.to_string());
                }
                if !arguments.probe.is_empty() {
                    let probes_dir = sidecar_dir_for_recording(&arguments.output);
                    match ProbeWriter::create(&probes_dir, false) {
                        Ok(pw) => probe_writer = Some(pw),
                        Err(error) => {
                            let message = error.to_string();
                            created.on_abort(AbortReason::ProducerFailed(message.clone()));
                            return Drained::Failed("probe_error", message);
                        }
                    }
                }
                game_build_seen = Some(game_build);
                writer = Some(created);
                false
            }
            Some(CaptureMessage::InitialState(mut state)) => {
                let Some(active) = writer.as_mut() else {
                    return Drained::Failed(
                        "capture_failed",
                        "capture initial state preceded its recording header".into(),
                    );
                };
                if initial_state_written || recorded_tick != 0 {
                    let message = "capture emitted more than one initial state S(0)".to_owned();
                    abort_writers(
                        &mut writer,
                        &mut probe_writer,
                        AbortReason::ProducerFailed(message.clone()),
                    );
                    return Drained::Failed("capture_failed", message);
                }
                state.canonicalize();
                let empty_events = mechcore_mcfr::TransitionEvents { events: Vec::new() };
                match active.on_tick(0, &state, &empty_events) {
                    Ok(ControlFlow::Continue(())) => {}
                    Ok(ControlFlow::Break(())) => {
                        abort_writers(&mut writer, &mut probe_writer, AbortReason::EarlyStop);
                        return Drained::Failed(
                            "mcfr_error",
                            "recording sink requested unexpected early stop".into(),
                        );
                    }
                    Err(error) => {
                        let message = error.to_string();
                        abort_writers(
                            &mut writer,
                            &mut probe_writer,
                            AbortReason::ProducerFailed(message.clone()),
                        );
                        return Drained::Failed("mcfr_error", message);
                    }
                }
                initial_state_written = true;
                false
            }
            Some(CaptureMessage::Transition {
                events,
                mut state,
                probe,
                terminal,
            }) => {
                let Some(active) = writer.as_mut() else {
                    return Drained::Failed(
                        "capture_failed",
                        "capture tick preceded its recording header".into(),
                    );
                };
                if !initial_state_written {
                    let message = "capture tick preceded its initial state S(0)".to_owned();
                    abort_writers(
                        &mut writer,
                        &mut probe_writer,
                        AbortReason::ProducerFailed(message.clone()),
                    );
                    return Drained::Failed("capture_failed", message);
                }
                let Some(next_tick) = recorded_tick.checked_add(1) else {
                    let message = "the recording holds more ticks than an MCFR counts".to_owned();
                    abort_writers(
                        &mut writer,
                        &mut probe_writer,
                        AbortReason::ProducerFailed(message.clone()),
                    );
                    return Drained::Failed("mcfr_error", message);
                };
                state.canonicalize();
                match active.on_tick(next_tick, &state, &events) {
                    Ok(ControlFlow::Continue(())) => {}
                    Ok(ControlFlow::Break(())) => {
                        abort_writers(&mut writer, &mut probe_writer, AbortReason::EarlyStop);
                        return Drained::Failed(
                            "mcfr_error",
                            "recording sink requested unexpected early stop".into(),
                        );
                    }
                    Err(error) => {
                        let message = error.to_string();
                        abort_writers(
                            &mut writer,
                            &mut probe_writer,
                            AbortReason::ProducerFailed(message.clone()),
                        );
                        return Drained::Failed("mcfr_error", message);
                    }
                }
                recorded_tick = next_tick;
                if let Err((code, error)) =
                    append_probe(probe_writer.as_mut(), next_tick, &arguments.probe, probe)
                {
                    abort_writers(
                        &mut writer,
                        &mut probe_writer,
                        AbortReason::ProducerFailed(error.clone()),
                    );
                    return Drained::Failed(code, error);
                }
                terminal_seen |= terminal;
                terminal_seen && settlement.is_some()
            }
            Some(CaptureMessage::Settlement(value)) => {
                if settlement.replace(value).is_some() {
                    let message = "capture settled twice".to_owned();
                    abort_writers(
                        &mut writer,
                        &mut probe_writer,
                        AbortReason::ProducerFailed(message.clone()),
                    );
                    return Drained::Failed("capture_failed", message);
                }
                terminal_seen
            }
            Some(CaptureMessage::Failure(error)) => {
                abort_writers(
                    &mut writer,
                    &mut probe_writer,
                    AbortReason::ProducerFailed(error.clone()),
                );
                return Drained::Failed("capture_failed", error);
            }
            // Forced timeout settles outside FightController.Update. The
            // headless completion confirms the last captured combat tick;
            // complete settlement must already have arrived through its hook.
            None if fight.is_finished() => {
                if let Some(message) = capture::poll() {
                    pending = Some(message);
                    continue;
                }
                if writer.is_none() || recorded_tick == 0 {
                    let message =
                        "the replay ended without fighting the requested round".to_owned();
                    abort_writers(
                        &mut writer,
                        &mut probe_writer,
                        AbortReason::ProducerFailed(message.clone()),
                    );
                    return Drained::Failed("capture_failed", message);
                }
                if settlement.is_none() {
                    let message = "fight ended without complete settlement".to_owned();
                    abort_writers(
                        &mut writer,
                        &mut probe_writer,
                        AbortReason::ProducerFailed(message.clone()),
                    );
                    return Drained::Failed("capture_failed", message);
                }
                true
            }
            None => {
                thread::sleep(RECORDING_POLL_INTERVAL);
                false
            }
        };
        if finished {
            let hashes = match writer.take().expect("writer checked above").on_finish(
                &capture::identities(),
                settlement.as_ref().expect("settlement checked above"),
            ) {
                Ok(hashes) => hashes,
                Err(error) => {
                    if let Some(pw) = probe_writer.take() {
                        pw.abort();
                    }
                    return Drained::Published {
                        response: Response::failure(request.id, "mcfr_error", error.to_string()),
                        published_probes: None,
                    };
                }
            };
            let probes_dir = if let Some(pw) = probe_writer.take() {
                let build = game_build_seen.as_deref().unwrap_or_default();
                match pw.finish(hashes.result_hash.clone(), build, "game", recorded_tick) {
                    Ok(dir) => Some(dir),
                    Err(error) => {
                        // Do NOT remove a pre-existing `.probes/` directory that
                        // `pw.finish` refused to overwrite or failed to publish.
                        remove_published(&arguments.output, None);
                        return Drained::Published {
                            response: Response::failure(
                                request.id,
                                "probe_error",
                                error.to_string(),
                            ),
                            published_probes: None,
                        };
                    }
                }
            } else {
                None
            };
            // `on_finish` has read the packaged file back and matched its hashes
            // before publishing it, and a recording's terminal tick is its last.
            let mut result = serde_json::json!({
                "recorded": true,
                "grbr": arguments.grbr,
                "round": arguments.round,
                "output": arguments.output,
                "tick_count": recorded_tick,
                "terminal_tick": recorded_tick,
                "hashes": hashes,
                "probe": arguments.probe,
            });
            if let Some(dir) = &probes_dir {
                result["probes_dir"] = serde_json::json!(dir);
            }
            return Drained::Published {
                response: Response::success(request.id, result),
                published_probes: probes_dir,
            };
        }
    }
}

/// Writes one tick's probe rows, refusing a tick whose rows do not answer
/// exactly the channels the recording asked for.
fn append_probe(
    writer: Option<&mut ProbeWriter>,
    tick: u32,
    asked: &[ProbeChannel],
    rows: ProbeRows,
) -> Result<(), (&'static str, String)> {
    for channel in ProbeChannel::ALL {
        let present = match channel {
            ProbeChannel::TargetRefs => rows.target_refs.is_some(),
            ProbeChannel::SkillAttackableChecker => rows.skill_attackable_checker.is_some(),
            ProbeChannel::TargetSearch => rows.target_search.is_some(),
            ProbeChannel::TargetCandidate => rows.target_candidate.is_some(),
            ProbeChannel::RvoSolve => rows.rvo_solve.is_some(),
            ProbeChannel::RvoNeighbour => rows.rvo_neighbour.is_some(),
            ProbeChannel::RvoVo => rows.rvo_vo.is_some(),
            ProbeChannel::ProjectileReach => rows.projectile_reach.is_some(),
            ProbeChannel::ExpRange => rows.exp_range.is_some(),
        };
        if present != asked.contains(&channel) {
            return Err((
                "capture_failed",
                format!(
                    "capture {} channel {}",
                    if present {
                        "produced unrequested"
                    } else {
                        "omitted requested"
                    },
                    channel.as_str()
                ),
            ));
        }
    }
    if asked.is_empty() {
        return Ok(());
    }
    let writer = writer.ok_or_else(|| {
        (
            "probe_error",
            "probe writer was not initialized for requested channels".to_owned(),
        )
    })?;
    let probe_err = |error: mechcore_protocol::ProbeError| ("probe_error", error.to_string());
    if let Some(rows) = rows.target_refs {
        writer.append(tick, rows.as_slice()).map_err(probe_err)?;
    }
    if let Some(rows) = rows.skill_attackable_checker {
        writer.append(tick, rows.as_slice()).map_err(probe_err)?;
    }
    if let Some(rows) = rows.target_search {
        writer.append(tick, rows.as_slice()).map_err(probe_err)?;
    }
    if let Some(rows) = rows.target_candidate {
        writer.append(tick, rows.as_slice()).map_err(probe_err)?;
    }
    if let Some(rows) = rows.rvo_solve {
        writer.append(tick, rows.as_slice()).map_err(probe_err)?;
    }
    if let Some(rows) = rows.rvo_neighbour {
        writer.append(tick, rows.as_slice()).map_err(probe_err)?;
    }
    if let Some(rows) = rows.rvo_vo {
        writer.append(tick, rows.as_slice()).map_err(probe_err)?;
    }
    if let Some(rows) = rows.projectile_reach {
        writer.append(tick, rows.as_slice()).map_err(probe_err)?;
    }
    if let Some(rows) = rows.exp_range {
        writer.append(tick, rows.as_slice()).map_err(probe_err)?;
    }
    Ok(())
}

fn stop_capture(runtime: &mut Runtime, request_id: u64) {
    let response = execute_internal_on_main(
        runtime,
        request_id,
        operations::InternalOperation::StopCapture,
    );
    if !response.ok {
        eprintln!(
            "mechcore-adapter: failed to restore capture state: {:?}",
            response.error
        );
    }
}

fn remove_published(path: &Path, published_probes: Option<&Path>) {
    if let Err(error) = fs::remove_file(path) {
        eprintln!(
            "mechcore-adapter: cannot remove failed recording artifact {}: {error}",
            path.display()
        );
    }
    if let Some(probes_dir) = published_probes
        && fs::symlink_metadata(probes_dir).is_ok_and(|meta| meta.file_type().is_dir())
        && let Err(error) = fs::remove_dir_all(probes_dir)
    {
        eprintln!(
            "mechcore-adapter: cannot remove failed probe directory {}: {error}",
            probes_dir.display()
        );
    }
}

fn successful_result(response: Response<Value>) -> Result<Value, Response<Value>> {
    if response.ok {
        Ok(response.result.unwrap_or(Value::Null))
    } else {
        Err(response)
    }
}

fn wait_menu_status(
    runtime: &mut Runtime,
    request_id: u64,
    deadline: Instant,
    description: &str,
    stable_samples: usize,
    predicate: impl Fn(&Value) -> bool,
) -> Result<Value, Response<Value>> {
    wait_status(
        runtime,
        request_id,
        &StatusWait {
            deadline,
            interval: MENU_POLL_INTERVAL,
            description,
            stable_samples,
        },
        abandoning,
        predicate,
    )
}

/// One status-polling wait: how long, how often, and what it is called.
///
/// The interval is the caller's because every sample is a synchronous
/// main-thread dispatch: a return to the menu is worth 50ms,
/// a match that lasts an hour is not.
struct StatusWait<'a> {
    deadline: Instant,
    interval: Duration,
    description: &'a str,
    stable_samples: usize,
}

/// Poll status until it satisfies `predicate`, `stop` asks to give up, or the
/// deadline passes. A `stop` that fires is reported as its own error code, so
/// a caller can tell an abandoned wait from a failed one.
///
/// Every wait gives up for a higher claim. An operation abandoned that way
/// leaves the game part-way through, which is what the adapter's own return to
/// the main menu is for: the claim is answered in seconds rather than after
/// however long this operation would have taken.
fn wait_status(
    runtime: &mut Runtime,
    request_id: u64,
    wait: &StatusWait<'_>,
    stop: impl Fn() -> bool,
    predicate: impl Fn(&Value) -> bool,
) -> Result<Value, Response<Value>> {
    let StatusWait {
        deadline,
        interval,
        description,
        stable_samples,
    } = *wait;
    let mut stable = 0;
    let mut last = Value::Null;
    loop {
        if stop() {
            let (code, message) = abandonment();
            return Err(Response::failure(
                request_id,
                code,
                format!("{message} while waiting for {description}"),
            ));
        }
        if Instant::now() >= deadline {
            return Err(Response::failure(
                request_id,
                "operation_timeout",
                format!("timed out waiting for {description}; last status: {last}"),
            ));
        }
        last = successful_result(execute_internal_on_main(
            runtime,
            request_id,
            operations::InternalOperation::Status,
        ))?;
        if predicate(&last) {
            stable += 1;
            if stable >= stable_samples {
                return Ok(last);
            }
        } else {
            stable = 0;
        }
        thread::sleep(interval);
    }
}

fn write_json_line(stream: &mut UnixStream, value: &impl serde::Serialize) -> io::Result<()> {
    serde_json::to_writer(&mut *stream, value)?;
    stream.write_all(b"\n")?;
    stream.flush()
}

fn verify_peer(stream: &UnixStream) -> io::Result<()> {
    let uid = peer_uid(stream)?;
    // SAFETY: geteuid has no preconditions.
    if uid != unsafe { libc::geteuid() } {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "peer uid does not match adapter uid",
        ));
    }
    Ok(())
}

#[cfg(target_os = "macos")]
fn peer_uid(stream: &UnixStream) -> io::Result<libc::uid_t> {
    let mut uid = 0;
    let mut gid = 0;
    // SAFETY: fd is live and uid/gid point to writable storage.
    let result = unsafe { libc::getpeereid(stream.as_raw_fd(), &raw mut uid, &raw mut gid) };
    if result != 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(uid)
}

#[cfg(target_os = "linux")]
fn peer_uid(stream: &UnixStream) -> io::Result<libc::uid_t> {
    let mut cred = libc::ucred {
        pid: 0,
        uid: 0,
        gid: 0,
    };
    let mut len =
        libc::socklen_t::try_from(std::mem::size_of::<libc::ucred>()).map_err(io::Error::other)?;
    // SAFETY: fd is live and cred/len point to writable storage for SO_PEERCRED.
    let result = unsafe {
        libc::getsockopt(
            stream.as_raw_fd(),
            libc::SOL_SOCKET,
            libc::SO_PEERCRED,
            (&raw mut cred).cast::<c_void>(),
            &raw mut len,
        )
    };
    if result != 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(cred.uid)
}

#[cfg(not(any(target_os = "macos", target_os = "linux")))]
fn peer_uid(_stream: &UnixStream) -> io::Result<libc::uid_t> {
    Err(io::Error::new(
        io::ErrorKind::Unsupported,
        "peer credential check is unsupported on this platform",
    ))
}

struct SocketCleanup(PathBuf);

impl Drop for SocketCleanup {
    fn drop(&mut self) {
        // Disarm first: once we remove the endpoint ourselves, the exit handler
        // must not unlink a path another adapter may have rebound since.
        ENDPOINT_ARMED.store(false, Ordering::SeqCst);
        let _ = fs::remove_file(&self.0);
    }
}

/// Endpoint to unlink when the hosting process exits.
///
/// The adapter runs on a detached thread inside the game, so a Unity shutdown
/// tears the process down without unwinding us and `SocketCleanup` never runs.
/// An exit handler makes the endpoint's lifetime equal the process lifetime,
/// which also covers the player closing the window. Deleting it earlier, from
/// `quit_game`, would leave a window where the game is still alive with no
/// endpoint, which a client cannot distinguish from an uninjected game.
static ENDPOINT_PATH: OnceLock<CString> = OnceLock::new();
static ENDPOINT_ARMED: AtomicBool = AtomicBool::new(false);

/// Why the running request is to be abandoned at its next polling point.
///
/// Nothing waits for a request to finish on its own once it has to stop: every
/// wait inside a long operation reads this, a capture included, and the
/// operation answers with the code [`abandonment`] names.
static ABANDON: AtomicU8 = AtomicU8::new(KEEP);
/// The level that outranked a running request, meaningful while
/// [`ABANDON`] is [`OUTRANKED`].
static ABANDON_LEVEL: AtomicU8 = AtomicU8::new(0);
const KEEP: u8 = 0;
/// A request of a strictly higher level is waiting.
const OUTRANKED: u8 = 1;
/// The client that asked has gone, so nobody is left to answer.
const DISCONNECTED: u8 = 2;
/// `quit_game` was asked.
const STOPPED: u8 = 3;

/// Set once the game has started to quit.
static QUITTING: AtomicBool = AtomicBool::new(false);

const STOPPED_MESSAGE: &str = "the game was stopped with quit_game";
const CANCELLED_CODE: &str = "cancelled";

/// Whether the running request is to stop where it is.
pub(crate) fn abandoning() -> bool {
    ABANDON.load(Ordering::SeqCst) != KEEP
}

/// The error code and message an abandoned request answers with.
pub(crate) fn abandonment() -> (&'static str, String) {
    match ABANDON.load(Ordering::SeqCst) {
        OUTRANKED => (
            EVICTED_CODE,
            format!(
                "a level {} request took the game",
                ABANDON_LEVEL.load(Ordering::SeqCst)
            ),
        ),
        STOPPED => (GAME_STOPPED_CODE, STOPPED_MESSAGE.to_owned()),
        _ => (
            CANCELLED_CODE,
            "the client closed its connection".to_owned(),
        ),
    }
}

extern "C" fn remove_endpoint_at_exit() {
    if !ENDPOINT_ARMED.load(Ordering::SeqCst) {
        return;
    }
    if let Some(path) = ENDPOINT_PATH.get() {
        // SAFETY: the stored CString is NUL-terminated and lives for the whole
        // process, so the pointer stays valid during teardown.
        unsafe { libc::unlink(path.as_ptr()) };
    }
}

fn arm_endpoint_cleanup(endpoint: &Path) {
    let Ok(path) = CString::new(endpoint.as_os_str().as_encoded_bytes()) else {
        return;
    };
    let first = ENDPOINT_PATH.set(path).is_ok();
    ENDPOINT_ARMED.store(true, Ordering::SeqCst);
    if first {
        // SAFETY: the handler is a plain extern "C" fn with no arguments and
        // touches only process-lifetime statics.
        unsafe { libc::atexit(remove_endpoint_at_exit) };
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A tick's rows answer exactly the channels asked for: a capture that
    /// drops one, or adds one nobody asked for, fails the recording rather
    /// than publishing a channel that means something else.
    #[test]
    fn probe_rows_answer_exactly_the_channels_asked_for() {
        let dir = tempfile::tempdir().unwrap();
        let target = dir.path().join("sample.probes");
        let mut writer = ProbeWriter::create(&target, false).unwrap();

        let (code, error) = append_probe(
            Some(&mut writer),
            1,
            &[ProbeChannel::TargetRefs],
            ProbeRows::default(),
        )
        .unwrap_err();
        assert_eq!(code, "capture_failed");
        assert!(
            error.contains("omitted requested channel target_refs"),
            "{error}"
        );
        let unrequested = ProbeRows {
            target_search: Some(Vec::new()),
            ..ProbeRows::default()
        };
        let (_, error) = append_probe(None, 1, &[], unrequested).unwrap_err();
        assert!(
            error.contains("produced unrequested channel target_search"),
            "{error}"
        );
        let asked = ProbeRows {
            skill_attackable_checker: Some(Vec::new()),
            ..ProbeRows::default()
        };
        append_probe(
            Some(&mut writer),
            1,
            &[ProbeChannel::SkillAttackableChecker],
            asked,
        )
        .unwrap();
        writer.abort();
    }

    #[test]
    fn remove_published_only_deletes_probes_published_by_current_capture() {
        let dir = tempfile::tempdir().unwrap();
        let output = dir.path().join("fight.mcfr");
        let existing_probes = sidecar_dir_for_recording(&output);
        fs::write(&output, b"mcfr").unwrap();
        fs::create_dir_all(&existing_probes).unwrap();
        fs::write(existing_probes.join("manifest.json"), b"keep").unwrap();

        // When `published_probes` is None, rollback removes the `.mcfr` but
        // preserves the pre-existing sibling `.probes/` directory untouched.
        remove_published(&output, None);
        assert!(!output.exists());
        assert_eq!(
            fs::read(existing_probes.join("manifest.json")).unwrap(),
            b"keep"
        );

        // When `published_probes` is Some(dir), rollback removes both.
        fs::write(&output, b"mcfr").unwrap();
        remove_published(&output, Some(&existing_probes));
        assert!(!output.exists());
        assert!(!existing_probes.exists());
    }

    #[test]
    fn listener_is_private_and_connectable() {
        let path = PathBuf::from(format!(
            "/tmp/mechcore-adapter-test-{}-{}.sock",
            std::process::id(),
            std::thread::current().name().unwrap_or("unnamed")
        ));
        let _ = fs::remove_file(&path);
        let listener = bind_listener(&path).unwrap();
        let metadata = fs::metadata(&path).unwrap();
        assert_eq!(metadata.permissions().mode() & 0o777, 0o600);
        let client = UnixStream::connect(&path).unwrap();
        let (_server, _) = listener.accept().unwrap();
        drop(client);
        drop(listener);
        fs::remove_file(path).unwrap();
    }

    #[test]
    fn socket_cleanup_removes_the_endpoint_and_disarms_the_exit_handler() {
        let path = PathBuf::from(format!(
            "/tmp/mechcore-adapter-cleanup-{}.sock",
            std::process::id()
        ));
        let _ = fs::remove_file(&path);
        let listener = bind_listener(&path).unwrap();
        assert!(path.exists());

        // Arm as the runtime would, then let the RAII guard run.
        ENDPOINT_ARMED.store(true, Ordering::SeqCst);
        drop(SocketCleanup(path.clone()));

        assert!(!path.exists(), "cleanup must remove the endpoint");
        assert!(
            !ENDPOINT_ARMED.load(Ordering::SeqCst),
            "cleanup must disarm the exit handler so it cannot unlink a rebound path"
        );
        drop(listener);
    }

    fn shared() -> Arc<Shared> {
        Arc::new(Shared {
            state: Mutex::new(State {
                scheduler: Scheduler::new(Instant::now()),
                writers: BTreeMap::new(),
                status: serde_json::json!({"status": "main_menu"}),
                stopping: None,
                scene_left: false,
                status_read: None,
            }),
            wake: Condvar::new(),
        })
    }

    /// Every claim is greeted: the game has many clients, and what one of
    /// them may do is decided per request, not per connection.
    #[test]
    fn every_claim_is_greeted_and_requests_wait_their_turn() {
        let path = PathBuf::from(format!(
            "/tmp/mechcore-adapter-claim-{}.sock",
            std::process::id()
        ));
        let _ = fs::remove_file(&path);
        let listener = bind_listener(&path).unwrap();
        let shared = shared();
        let identity = GameIdentity {
            adapter: "ab".into(),
            headless: true,
            offline: true,
            linger_seconds: Some(30),
        };
        thread::spawn({
            let shared = Arc::clone(&shared);
            move || greet_clients(&listener, &shared, &identity)
        });

        let (mut first, answer) = claim_and_read(&path, 1, "batch");
        assert_eq!(answer["kind"], "hello");
        let (mut second, answer) = claim_and_read(&path, 1, "shell");
        assert_eq!(answer["kind"], "hello");

        // A round waits for its turn; the game is not ready yet.
        let answer = request(&mut first, 1, "record_replay_round");
        assert_eq!(
            answer,
            serde_json::json!({"kind": "queued", "id": 1, "position": 1})
        );
        // `quit_match` also waits for its turn without any lease.
        let answer = request(&mut second, 1, "quit_match");
        assert_eq!(
            answer,
            serde_json::json!({"kind": "queued", "id": 1, "position": 2})
        );
        // Status returns both what the game last said and the live queue snapshot, without waiting.
        let answer = request(&mut second, 2, "status");
        assert_eq!(answer["result"]["status"], "main_menu");
        assert_eq!(answer["result"]["queue"]["queued"][0]["client"], "batch");
        assert_eq!(
            answer["result"]["queue"]["queued"][1]["operation"],
            "quit_match"
        );
        assert_eq!(answer["result"]["queue"]["ready"], false);

        // A client that goes takes its waiting requests with it.
        drop(first);
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            let answer = request(&mut second, 3, "status");
            if answer["result"]["queue"]["queued"].as_array().map(Vec::len) == Some(1) {
                assert_eq!(answer["result"]["queue"]["queued"][0]["client"], "shell");
                assert_eq!(answer["result"]["queue"]["clients"][0]["cancelled"], 1);
                break;
            }
            assert!(Instant::now() < deadline, "the closed client stayed queued");
            thread::sleep(Duration::from_millis(20));
        }

        // Anything that is not a claim is refused as such, not left to look
        // like an adapter that stopped answering.
        let mut stranger = UnixStream::connect(&path).unwrap();
        let mut reader = BufReader::new(stranger.try_clone().unwrap());
        stranger
            .write_all(b"{\"id\":1,\"operation\":\"status\"}\n")
            .unwrap();
        let mut line = String::new();
        reader.read_line(&mut line).unwrap();
        assert_eq!(
            serde_json::from_str::<Value>(&line).unwrap()["kind"],
            "refused"
        );
        drop(second);
        let _ = fs::remove_file(path);
    }

    fn claim_and_read(path: &Path, level: u8, client: &str) -> (UnixStream, Value) {
        let mut stream = UnixStream::connect(path).unwrap();
        write_json_line(&mut stream, &Claim::current(level, client)).unwrap();
        let answer = read_line(&stream);
        (stream, answer)
    }

    fn request(stream: &mut UnixStream, id: u64, operation: &str) -> Value {
        write_json_line(
            stream,
            &serde_json::json!({"id": id, "operation": operation, "arguments": {}}),
        )
        .unwrap();
        read_line(stream)
    }

    fn read_line(stream: &UnixStream) -> Value {
        let mut line = String::new();
        let mut byte = [0u8; 1];
        let mut stream = stream;
        while stream.read(&mut byte).unwrap() == 1 && byte[0] != b'\n' {
            line.push(byte[0] as char);
        }
        serde_json::from_str(&line).unwrap()
    }
}
