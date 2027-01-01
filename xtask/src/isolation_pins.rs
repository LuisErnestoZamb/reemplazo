//! Source pins for kernel fixes no QEMU lane drives: a hostile ring-3 program,
//! a disk larger than FAT16, a log region inside a partition.

#[cfg(test)]
mod tests {
    use crate::f15_pins::tests::{block_after, code, index_of};

    #[test]
    fn interrupt_entry_clears_the_direction_flag_first() {
        let path = crate::repo_root().join("kernel/src/interrupts.S");
        let asm = std::fs::read_to_string(path).expect("interrupts.S");
        let entry = asm.split("\nisr_common:").nth(1).expect("isr_common");
        assert!(entry.trim_start().starts_with("cld"));
    }

    #[test]
    fn ring3_exceptions_kill_the_task_except_machine_ones() {
        let idt = code("kernel/src/idt.rs");
        index_of(
            &idt,
            "vector @ 0..=31 if cs & 3 == 3 && !matches!(vector, 2 | 8 | 18)",
            "idt.rs",
        );
    }

    #[test]
    fn a_dead_process_is_never_resumed() {
        let hook = code("kernel/src/userland/mod.rs");
        let hook = block_after(&hook, "fn syscall_hook(", "mod.rs");
        let kill = index_of(hook, "f.rax == spawn::NR_KILL", "syscall_hook");
        assert!(kill < index_of(hook, "dispatch_resume(f)", "syscall_hook"));

        let sched = code("kernel/src/userland/sched.rs");
        let schedule = block_after(&sched, "pub fn schedule(", "sched.rs");
        index_of(schedule, "wait_for_timed_peer()", "schedule");
        let fault = block_after(&sched, "pub fn on_user_fault(", "sched.rs");
        index_of(fault, "wait_for_timed_peer()", "on_user_fault");
        let none = block_after(schedule, "let Some(next) = next else {", "schedule");
        let refuse = index_of(none, "if dead {", "schedule");
        assert!(refuse < index_of(none, "thread.state = ThreadState::Running", "schedule"));
    }

    #[test]
    fn a_listening_port_has_one_owner_system_wide() {
        let table = code("socktable/src/programs.rs");
        let bind = block_after(&table, "pub fn bind<", "programs.rs");
        let taken = index_of(bind, "self.is_taken(set, port)", "bind");
        assert!(taken < index_of(bind, "self.arm(", "bind"));
    }

    /// A yes to a driver comes from the person: no other program can type it,
    /// ask for it, or paint over the question.
    #[test]
    fn only_the_desktop_reaches_the_program_that_asks_about_drivers() {
        let work = code("kernel/src/userland/driver_work.rs");
        let desktop = block_after(&work, "fn is_desktop(", "driver_work.rs");
        index_of(
            desktop,
            "drivers::is_desktop(pid, spawn::has_parent(pid), sched::is_alive(pid))",
            "is_desktop",
        );
        let asks = block_after(&work, "fn asks_the_person(", "driver_work.rs");
        index_of(
            asks,
            "is_drivers(pid) && spawn::parent(pid).is_some_and(is_desktop)",
            "asks_the_person",
        );
        for call in ["fn sys_driver_work(", "fn sys_driver_answer("] {
            let body = block_after(&work, call, "driver_work.rs");
            let refuse = "if !asks_the_person(sched::current_pid()) {";
            assert!(index_of(body, refuse, call) < index_of(body, "shared(", call));
        }
        // The steps and the button to try again are the desktop's.
        let retry = block_after(&work, "fn sys_driver_retry(", "driver_work.rs");
        let refuse = "if !is_desktop(sched::current_pid()) {";
        let refused = index_of(retry, refuse, "sys_driver_retry");
        assert!(refused < index_of(retry, "shared(Rows::ask_retry)", "sys_driver_retry"));
        let steps = code("kernel/src/steplog.rs");
        let read = block_after(&steps, "fn sys_steplog_read(", "steplog.rs");
        let refuse = "if !driver_work::is_desktop(sched::current_pid()) {";
        let refused = index_of(read, refuse, "sys_steplog_read");
        assert!(refused < index_of(read, "validated_slice_mut(", "sys_steplog_read"));
        // So are the power, the SSH service and the kernel's log.
        let syscall = code("kernel/src/userland/syscall.rs");
        let machine = block_after(&syscall, "fn dispatch_machine(", "syscall.rs");
        let refuse = "if !super::driver_work::is_desktop(super::sched::current_pid()) {";
        let refused = index_of(machine, refuse, "dispatch_machine");
        for call in [
            "sys_power_off()",
            "sys_sshd_state(",
            "sys_kernel_log_read(",
            "access::sys_change(",
        ] {
            assert!(refused < index_of(machine, call, "dispatch_machine"));
        }
        let off = block_after(&syscall, "fn sys_power_off(", "syscall.rs");
        let settled = index_of(off, "storage::settle()", "sys_power_off");
        assert!(settled < index_of(off, "power::power_off", "sys_power_off"));
        let may = block_after(&work, "fn may_send(", "driver_work.rs");
        index_of(may, "!is_drivers(to) || is_desktop(from)", "may_send");
        let may = block_after(&work, "fn may_cover(", "driver_work.rs");
        index_of(
            may,
            "pid == owner || !asks_the_person(owner) || is_desktop(pid)",
            "may_cover",
        );

        let ipc = code("kernel/src/userland/ipc.rs");
        let send = block_after(&ipc, "fn sys_send(", "ipc.rs");
        let refuse = index_of(send, "!driver_work::may_send(current_pid(),", "sys_send");
        assert!(refuse < index_of(send, "slots::inbox(slot)", "sys_send"));

        let window = code("kernel/src/userland/gfx_window.rs");
        let create = block_after(&window, "fn sys_create(", "gfx_window.rs");
        let refuse = index_of(create, "!driver_work::may_cover(pid,", "sys_create");
        assert!(refuse < index_of(create, ".add_user_window(", "sys_create"));

        // Its name counts from its first moment, not once it is loaded.
        let launch = code("kernel/src/userland/launch.rs");
        let start = block_after(&launch, "fn start(", "launch.rs");
        index_of(start, "launch.name = Some(name)", "start");
    }

    /// A program is refused before it can learn whether the file exists.
    #[test]
    fn a_program_uses_only_the_files_it_was_given() {
        let fs = code("kernel/src/userland/fs.rs");
        for (call, check) in [
            ("fn sys_open(", "access::check(bytes)"),
            ("fn sys_unlink(", "access::check(path)"),
            ("fn sys_rename(", "access::check(old).and_then("),
        ] {
            let body = block_after(&fs, call, "fs.rs");
            assert!(index_of(body, check, call) < index_of(body, "vfs::check_parent(", call));
        }
        let directory = block_after(&fs, "fn directory_path(", "fs.rs");
        let check = index_of(directory, "access::check(path)?;", "directory_path");
        assert!(check < index_of(directory, "vfs::check_parent(", "directory_path"));
        for (call, act) in [
            ("fn sys_mkdir(", ".and_then(vfs::mkdir)"),
            ("fn sys_rmdir(", "vfs::lookup(path)"),
        ] {
            let body = block_after(&fs, call, "fs.rs");
            assert!(index_of(body, "directory_path(path_ptr,", call) < index_of(body, act, call));
        }
        let rename = block_after(&fs, "fn sys_rename(", "fs.rs");
        index_of(rename, "access::check_new(new)", "sys_rename");
        let create = block_after(&fs, "fn create(", "fs.rs");
        index_of(create, "access::check_new(path)?;", "create");
        let release = block_after(&fs, "fn release_pid(", "fs.rs");
        index_of(release, "access::release_pid(pid);", "release_pid");
        let spawn = code("kernel/src/userland/spawn.rs");
        let path = block_after(&spawn, "fn spawn_path(", "spawn.rs");
        let check = index_of(path, "access::check(path)?;", "spawn_path");
        assert!(check < index_of(path, "vfs::lookup(", "spawn_path"));
        let access = code("kernel/src/userland/access.rs");
        let check = block_after(&access, "fn check(", "access.rs");
        index_of(check, "is_desktop(pid) ||", "check");
        index_of(check, "unwrap_or(false)", "check");
        let launch = code("kernel/src/userland/launch.rs");
        let program = block_after(&launch, "fn program(", "launch.rs");
        let wait = index_of(program, "access::wait_for_roots(", "program");
        assert!(wait < index_of(program, "turn::dying()", "program"));
    }

    /// Every path of an SSH session becomes one of its folder before anything
    /// looks at it, and the service starts no program.
    #[test]
    fn an_ssh_session_has_only_its_folder() {
        let fs = code("kernel/src/userland/fs.rs");
        for (call, resolve, check) in [
            ("fn sys_open(", "access::resolve(bytes,", "open_root(flags)"),
            ("fn sys_unlink(", "access::resolve(path,", "access::check("),
            ("fn sys_rename(", "access::resolve(old,", "access::check("),
            ("fn sys_rename(", "access::resolve(new,", "access::check("),
            ("fn directory_path(", "access::resolve(", "access::check("),
        ] {
            let body = block_after(&fs, call, "fs.rs");
            assert!(index_of(body, resolve, call) < index_of(body, check, call));
        }
        // No other call of this file takes a path.
        assert_eq!(fs.matches("userptr::validated_slice(").count(), 6);
        let rmdir = block_after(&fs, "fn sys_rmdir(", "fs.rs");
        let refused = index_of(rmdir, "access::check_remove(path)", "sys_rmdir");
        assert!(refused < index_of(rmdir, "vfs::rmdir(path)", "sys_rmdir"));

        let access = code("kernel/src/userland/access.rs");
        let check = block_after(&access, "fn check(", "access.rs");
        let session = index_of(check, "sshd::session_root(pid)", "check");
        assert!(session < index_of(check, "is_desktop(pid) ||", "check"));

        let spawn = code("kernel/src/userland/spawn.rs");
        for (call, act) in [
            ("fn sys_spawn(", "hello_bytes()"),
            ("fn spawn_path(", "in_store(path)"),
        ] {
            let body = block_after(&spawn, call, "spawn.rs");
            let refused = index_of(body, "access::check_spawn()", call);
            assert!(refused < index_of(body, act, call));
        }

        // The remote commands know no other way to a file.
        let exec = code("kernel/src/sshd/exec.rs");
        for way in ["vfs", "crate::fs", "userland::fs", "fat::", "read_sectors"] {
            assert!(!exec.contains(way), "exec.rs: {way}");
        }
        let files = code("kernel/src/userland/remote_files.rs");
        let find = block_after(&files, "fn find(", "remote_files.rs");
        let steps = [
            "access::resolve(path,",
            "access::check(path)?;",
            "vfs::lookup(path)",
        ];
        assert!(steps.map(|step| index_of(find, step, "find")).is_sorted());
        // `save` is the only writer: it keeps a state command's answer as a file in
        // /remote. Nothing else in the module writes, removes or renames.
        assert_eq!(files.matches("vfs::lookup(").count(), 2);
        let save = index_of(&files, "pub(crate) fn save(", "remote_files.rs");
        let slot = index_of(&files, "fn find(", "remote_files.rs");
        let reads_only = format!("{}{}", &files[..save], &files[slot..]);
        for way in [
            "write(",
            "create(",
            "truncate(",
            "unlink(",
            "rename(",
            "mkdir(",
            "rmdir(",
        ] {
            assert!(!reads_only.contains(way), "remote_files.rs: {way}");
        }
        assert!(
            files[save..slot].contains("vfs::create(") && files[save..slot].contains("vfs::write(")
        );
        assert!(!files[save..slot].contains("unlink(") && !files[save..slot].contains("rename("));
    }

    /// The slot of an open directory or of one with files is never given away,
    /// and an exclusive create never opens what is there.
    #[test]
    fn a_directory_in_use_stays_and_an_exclusive_create_is_exclusive() {
        let fs = code("kernel/src/userland/fs.rs");
        let rmdir = block_after(&fs, "fn sys_rmdir(", "fs.rs");
        let open = index_of(rmdir, "slot_is_open(slot)", "sys_rmdir");
        assert!(open < index_of(rmdir, "vfs::rmdir(path)", "sys_rmdir"));
        let create = block_after(&fs, "fn sys_open(", "fs.rs");
        let taken = "Ok(_) if flags & O_EXCL != 0 => return EEXIST,";
        let taken = index_of(create, taken, "sys_open");
        assert!(taken < index_of(create, "Ok(s) => s,", "sys_open"));
        let room = index_of(create, "!has_room() => return ENOMEM,", "sys_open");
        assert!(room < index_of(create, "match create(bytes)", "sys_open"));
        let vfs = code("kernel/src/userland/vfs.rs");
        let rmdir = block_after(&vfs, "pub fn rmdir(", "vfs.rs");
        let holds = index_of(rmdir, "return Err(ENOTEMPTY);", "rmdir");
        assert!(holds < index_of(rmdir, ".clear();", "rmdir"));
    }

    #[test]
    fn a_driver_is_downloaded_once_and_stored_as_it_was_shown() {
        let work = code("kernel/src/userland/driver_work.rs");
        let obey = block_after(&work, "fn obey(", "driver_work.rs");
        let same = index_of(obey, "rows.answered(&answer)?", "obey");
        let approve = "table.approve(part, &name, build, &shown)";
        assert!(same < index_of(obey, approve, "obey"));
        index_of(obey, "search(self.agreed, self.schedule.is_some())", "obey");
        let hear = block_after(&work, "fn hear(", "driver_work.rs");
        let shared = index_of(hear, "job.rows.push(at)", "hear");
        assert!(shared < index_of(hear, "self.jobs.push(Job {", "hear"));
        let take = block_after(&work, "fn take(", "driver_work.rs");
        let add = index_of(take, "place.table.add(", "take");
        let store = index_of(take, "self.store_checked();", "take");
        assert!(index_of(take, "place.check(", "take") < add && add < store);
        assert!(store < index_of(take, "self.serve(at, name, build)", "take"));
        // Without a question, and only through what the checks said.
        let stored = block_after(&work, "fn check_stored(", "driver_work.rs");
        let mark = index_of(
            stored,
            "place.table.mark(at, good.as_ref())",
            "check_stored",
        );
        assert!(mark < index_of(stored, "self.store_checked();", "check_stored"));
        // Only the person declines a build.
        assert_eq!(work.matches("table.decline(").count(), 1);
        index_of(obey, "table.decline(part, &name, build)", "obey");
    }

    #[test]
    fn the_installer_decides_before_it_writes() {
        let disk = code("kernel/src/install/disk.rs");
        let check = block_after(&disk, "pub(super) fn check_size(", "disk.rs");
        index_of(check, "p2_geometry(target)", "check_size");
        let paper = block_after(&disk, "fn p2_geometry(", "disk.rs");
        index_of(paper, "fat::geometry_with(p2,", "p2_geometry");
        let last = block_after(&disk, "fn p2_last_lba(", "disk.rs");
        index_of(last, ".min(P2_FIRST_LBA + P2_MAX_SECTORS)", "p2_last_lba");

        let offline = code("kernel/src/install/offline.rs");
        let guided = block_after(&offline, "pub(crate) fn guided_install(", "offline.rs");
        let write = index_of(guided, "install_payload(", "guided_install");
        for check in [
            "check_size(target)?",
            "ata::has_target_magic)",
            "check_room(",
        ] {
            assert!(index_of(guided, check, "guided_install") < write, "{check}");
        }

        let flat = |text: &str| text.split_whitespace().collect::<String>();
        let shown = "before.first_chunk() != Some(start) { return Err(";
        let guided = flat(guided);
        assert!(
            index_of(&guided, &flat(shown), "guided_install")
                < index_of(&guided, "install_payload(", "guided_install")
        );

        // The installer's source and a disk that cannot be read are never erased.
        let screen = code("kernel/src/install_console.rs");
        for rule in [
            "match (entry.marker, start) { (Marker::Target, _) => Permission::Marked, \
             (Marker::Unmarked, Some(_)) => Permission::Unmarked, _ => Permission::Never,",
            "(entry.marker == Marker::Unmarked && entry.disk.read_sectors(0, &mut start))",
        ] {
            index_of(flat(&screen), &flat(rule), "install_console.rs");
        }
        let shell = code("kernel/src/shell.rs");
        index_of(&shell, "install::Permit::Marked", "shell.rs");
        assert!(!shell.contains("Permit::Shown"));

        let mock = code("kernel/src/install/mock.rs");
        let run = block_after(&mock, "pub(crate) fn netinstall_run(", "mock.rs");
        let refuse = index_of(run, "stack.dev.kind() !=", "netinstall_run");
        assert!(refuse < index_of(run, "download(stack", "netinstall_run"));
    }

    #[test]
    fn the_shell_screen_is_its_own_and_a_wait_without_the_clock_ends() {
        let exec = code("kernel/src/sshd/exec.rs");
        let refuse = index_of(
            &exec,
            "needs_the_devices(rest) && crate::services::beside_desktop()",
            "exec.rs",
        );
        assert!(refuse < index_of(&exec, "crate::shell::execute(", "exec.rs"));
        let power = code("kernel/src/power.rs");
        let wait = block_after(&power, "pub fn wait_ms(", "power.rs");
        index_of(wait, "if !interrupts_enabled()", "wait_ms");
    }

    #[test]
    fn a_process_slot_starts_clean() {
        let mm = code("kernel/src/userland/mm.rs");
        assert!(!mm.contains("table_count: self.table_count"));
        let spawn = code("kernel/src/userland/spawn.rs");
        let free = block_after(&spawn, "fn free_record(", "spawn.rs");
        index_of(free, "reap_orphans()", "free_record");
        // An orphan's memory goes when anybody ends or waits, but never while
        // the processor is still on it.
        let orphans = block_after(&spawn, "fn reap_orphans(", "spawn.rs");
        let loaded = index_of(orphans, "!memory::is_loaded(", "reap_orphans");
        let current = index_of(orphans, "!= current_pid()", "reap_orphans");
        assert!(loaded.max(current) < index_of(orphans, "reap(child)", "reap_orphans"));
        // And whoever lost its slot does not keep the processor.
        let sched = code("kernel/src/userland/sched.rs");
        let schedule = block_after(&sched, "pub fn schedule(", "sched.rs");
        let dead: String = schedule.split_whitespace().collect();
        index_of(
            dead,
            "letdead=s.proc(old_pid).is_none_or(|p|!p.active().is_some_and(|thread|!thread.has_ended()));",
            "schedule",
        );
        for caller in ["fn terminate(", "fn sys_waitpid(", "fn sys_wait_any("] {
            let body = block_after(&spawn, caller, "spawn.rs");
            index_of(body, "reap_orphans()", caller);
        }
        let end = block_after(&spawn, "fn terminate(", "spawn.rs");
        assert!(
            index_of(end, "publish_exit(pid, code)", "terminate")
                < index_of(end, "reap_orphans()", "terminate")
        );
    }

    /// Every way in which the machine starts again while programs run.
    #[test]
    fn a_restart_waits_for_the_files() {
        let storage = code("kernel/src/userland/storage.rs");
        let settle = block_after(&storage, "fn settle(", "storage.rs");
        let begin = index_of(settle, "Operation::begin()", "settle");
        let wait = index_of(settle, "sched::is_ending(fs::has_unsaved)", "settle");
        assert!(begin < wait && wait < index_of(settle, "commit(None)", "settle"));
        let sched = code("kernel/src/userland/sched.rs");
        let divert = block_after(&sched, "fn divert(", "sched.rs");
        index_of(divert, "p.kill_pending = true", "divert");

        for (file, function, end) in [
            ("mod.rs", "fn process_exit(", "sched::exit_current("),
            ("mod.rs", "fn fault_hook(", "spawn::terminate("),
            ("../sshd/exec.rs", "fn run_command(", "power::reboot()"),
        ] {
            let source = code(&format!("kernel/src/userland/{file}"));
            let body = block_after(&source, function, file);
            let settle = index_of(body, "storage::settle()", function);
            index_of(&body[settle..], end, function);
        }
    }

    #[test]
    fn a_program_that_reads_the_log_waits_for_the_disk() {
        let log = code("kernel/src/userland/log.rs");
        let read = block_after(&log, "fn sys_log_read(", "log.rs");
        let begin = index_of(read, "Operation::begin()", "sys_log_read");
        let disk = index_of(read, "logdisk::read(", "sys_log_read");
        assert!(begin < disk);
        // Its buffer may be gone after the wait.
        index_of(&read[disk..], "userptr::validate(", "sys_log_read");
    }

    #[test]
    fn closing_a_tls_connection_sends_what_was_accepted() {
        let net = code("kernel/src/userland/net.rs");
        let close = block_after(&net, "fn sys_close(", "net.rs");
        let refused = "if secure && let Err(errno) = send_the_rest(handle) {";
        let sent = index_of(close, refused, "sys_close");
        assert!(sent < index_of(close, "programs.close(index)", "sys_close"));
        assert!(block_after(close, refused, "sys_close").contains("return errno;"));
        let rest = block_after(&net, "fn send_the_rest(", "net.rs");
        // Another thread of the program may be inside the session, or have
        // closed it. Neither may end with the session dropped here.
        let network = block_after(rest, "if !crate::netstack::wait_until_free() {", "net.rs");
        assert!(network.contains("return Err(EAGAIN);"));
        // Others run in the wait, so every turn of the loop asks again.
        let turn = block_after(rest, "loop {", "send_the_rest");
        let looked = "let Some(index) = find(handle, current_pid()) else {";
        let gone = block_after(turn, looked, "send_the_rest");
        assert!(gone.contains("return Err(EINVAL);"));
        let used = index_of(turn, "on_session(index,", "send_the_rest");
        assert!(index_of(turn, looked, "send_the_rest") < used);
        assert!(used < index_of(turn, "wait_for_network(", "send_the_rest"));
        for part in [
            "Operation::begin()",
            "connection.flush()",
            "is_late(deadline)",
        ] {
            index_of(rest, part, "send_the_rest");
        }
        // A session that got no handle.
        let upgrade = block_after(&net, "fn sys_tls_upgrade(", "net.rs");
        index_of(
            upgrade,
            "if find(handle, pid) != Some(index) => EINVAL,",
            "sys_tls_upgrade",
        );
    }

    /// Whoever has the port next gets no connection made for a dead server, and
    /// no socket is touched while somebody is in the middle of using the stack.
    #[test]
    fn a_dead_server_leaves_no_socket_listening() {
        let net = code("kernel/src/userland/net.rs");
        let settle = block_after(&net, "fn settle(", "net.rs");
        let free = block_after(settle, "if !crate::netstack::in_use() {", "settle");
        index_of(free, "with_stack(abort_leftovers)", "settle");
        let own = block_after(&net, "pub fn release_pid(", "net.rs");
        let over = index_of(own, "programs.release(pid)", "release_pid");
        assert!(over < index_of(own, "settle();", "release_pid"));
        // The peers hear of it before the sockets are gone.
        let both = block_after(&net, "fn abort_leftovers(", "net.rs");
        let steps = [
            "programs.abort_over(",
            "stack.poll();",
            "programs.remove_over(",
        ];
        let steps = steps.map(|step| index_of(both, step, "abort_leftovers"));
        assert!(steps.is_sorted());
    }

    /// A lent level goes back when the lock is released or the operation of the
    /// holder is over, so only a thread in one gets it.
    #[test]
    fn a_level_is_lent_only_to_who_gives_it_back() {
        let sched = code("kernel/src/userland/sched.rs");
        let lend = block_after(&sched, "pub(super) fn lend(", "sched.rs");
        let busy = index_of(lend, "thread.operations > 0", "lend");
        for lent in ["lock.lend(&mut thread.share", "share.lend_operation(level)"] {
            assert!(busy < index_of(lend, lent, "lend"));
        }
        let leave = block_after(&sched, "pub(super) fn leave_operation(", "sched.rs");
        index_of(leave, "share.operation_over()", "leave_operation");
        let turn = code("kernel/src/userland/turn.rs");
        let drop = block_after(&turn, "impl Drop for Locked", "turn.rs");
        index_of(drop, "sched::take_back(self.0.0.release())", "Locked");
        let netstack = code("kernel/src/netstack.rs");
        let hold = block_after(&netstack, "pub(crate) fn hold(", "netstack.rs");
        assert!(block_after(hold, "if on {", "hold").contains("HOLDER.store("));
        assert_eq!(hold.matches("HOLDER.store(").count(), 1);
    }

    #[test]
    fn a_running_ahci_port_keeps_its_frames() {
        let ahci = code("kernel/src/ahci.rs");
        let drop = block_after(&ahci, "impl Drop for AhciDisk", "ahci.rs");
        index_of(drop, "if self.stop_engines()", "drop");
        let attach = block_after(&ahci, "fn attach(", "ahci.rs");
        let owned = index_of(attach, "AhciDisk {", "attach");
        assert!(owned < index_of(attach, "bring_up(", "attach"));
        let program = block_after(&ahci, "fn program(", "ahci.rs");
        let check = index_of(program, "cmd & reg::CMD_ST == 0", "program");
        assert!(check < index_of(program, "reg::PORT_CI, 1", "program"));
    }

    #[test]
    fn logging_needs_an_unpartitioned_region() {
        let log = code("kernel/src/logdisk.rs");
        let init = block_after(&log, "fn init_sectors(", "logdisk.rs");
        let check = index_of(init, "!region_is_unpartitioned(", "init_sectors");
        assert!(check < index_of(init, "ENABLED = true", "init_sectors"));
    }

    /// The clock both cores share only drops when both request it, so the
    /// second core has to be asleep before the first transition is tried.
    #[test]
    fn the_second_core_sleeps_before_the_clock_is_lowered() {
        let pstate = code("kernel/src/pstate.rs");
        let init = block_after(&pstate, "pub(crate) fn init(", "pstate.rs");
        let merom = index_of(init, "!mmpolicy::eist_supported(", "init");
        let park = index_of(init, "second_core::park(low_page, other as u16)", "init");
        let first = index_of(init, "let control = mmpolicy::pstate_transition(", "init");
        assert!(merom < park && park < first);
        index_of(init, "second_core::enable_deep_idle()", "init");
        let shell = code("kernel/src/shell.rs");
        let idle = block_after(&shell, "fn idle(", "shell.rs");
        index_of(idle, "crate::power::idle()", "shell idle");
    }

    #[test]
    fn entropy_is_mixed_and_renewed() {
        let entropy = code("kernel/src/entropy.rs");
        let ensure = block_after(&entropy, "fn ensure_seeded(", "entropy.rs");
        index_of(ensure, ">= RESEED_TICKS", "ensure_seeded");
        index_of(code("kernel/src/pit.rs"), "entropy::note_event()", "pit.rs");
        index_of(
            code("kernel/src/main.rs"),
            "entropy::mix_secret(raw)",
            "main.rs",
        );
    }

    /// It used to restart the computer after four minutes without a key, and
    /// then on Esc. Now nothing the user does ends it: only a machine where it
    /// cannot work at all does.
    #[test]
    fn the_desktop_only_leaves_when_it_cannot_work() {
        let main = code("user/desktop/src/main.rs");
        let exits = |text: &str| text.matches("sys::exit(").count();
        let fatal = block_after(&main, "fn fatal(", "main.rs");
        let entry = block_after(&main, "fn main()", "main.rs");
        let event_loop = block_after(entry, "    loop {", "main");
        assert_eq!((exits(fatal), exits(entry), exits(&main)), (1, 1, 2));
        assert_eq!(exits(event_loop), 0, "the exit is before the loop");
        let shell = code("user/desktop/src/shell.rs");
        assert_eq!(exits(&shell), 0);
    }
}
