// SPDX-License-Identifier: AGPL-3.0-or-later
//
// A root engine's plugins do not run as root (#648; the devices' engine is root): each worker and the scan helper become a
// user of their own with no privileges, and still load, save and restore state in folders only root can open, make assets
// and come back after a crash. Needs root: skipped (77) otherwise. Linux.
//   oscairn-worker-unprivileged-test WORKER HOSTILE-WORKER SCAN FIXTURE SYSEX-FIXTURE HANGING-FIXTURE
#include <oscairn/assets.h>
#include <oscairn/plugin_host.h>
#include <chrono>
#include <csignal>
#include <cstdio>
#include <cstdlib>
#include <filesystem>
#include <fstream>
#include <grp.h>
#include <iterator>
#include <pthread.h>
#include <sched.h>
#include <sstream>
#include <string>
#include <sys/resource.h>
#include <sys/stat.h>
#include <sys/wait.h>
#include <thread>
#include <unistd.h>

namespace
{
    namespace fs = std::filesystem;
    using namespace std::chrono_literals;
    int failures = 0;
    void check(bool ok, const std::string& what) { if(!ok) { std::fprintf(stderr, "FAIL: %s\n", what.c_str()); ++failures; } }
    std::string read(const fs::path& file) { std::ifstream in(file, std::ios::binary); return {std::istreambuf_iterator<char>(in), {}}; }

    // A line of /proc/PID/status, its fields joined by single spaces.
    std::string status(long pid, const std::string& key)
    {
        std::istringstream in(read("/proc/" + std::to_string(pid) + "/status"));
        for(std::string line; std::getline(in, line);)
        {
            if(line.rfind(key + ":", 0) != 0) continue;
            std::istringstream fields(line.substr(key.size() + 1)); std::string all;
            for(std::string f; fields >> f;) all += (all.empty() ? "" : " ") + f;
            return all;
        }
        return "none";
    }
    // One user and group in every slot, not root's, no other group, no capability, none to gain. The user.
    long unprivileged(long pid, const std::string& who)
    {
        const long user = std::atol(status(pid, "Uid").c_str());
        const auto id = std::to_string(user), four = id + " " + id + " " + id + " " + id;
        check(user > 0, who + " runs as a user of its own: " + status(pid, "Uid"));
        check(status(pid, "Uid") == four && status(pid, "Gid") == four, who + "'s users " + status(pid, "Uid") + ", groups " + status(pid, "Gid"));
        check(status(pid, "Groups").empty(), who + " in no other group: " + status(pid, "Groups"));
        for(const char* set : {"CapInh", "CapPrm", "CapEff", "CapAmb"})
            check(std::stoull(status(pid, set), nullptr, 16) == 0, who + "'s " + set + ": " + status(pid, set));
        check(status(pid, "NoNewPrivs") == "1", who + " can gain no privileges");
        return user;
    }
    template<class F> bool eventually(F f) { for(int i = 0; i < 1000; ++i) { if(f()) return true; std::this_thread::sleep_for(10ms); } return false; }
}

int main(int argc, char** argv)
{
    if(argc != 7) { std::fprintf(stderr, "usage: %s WORKER HOSTILE-WORKER SCAN FIXTURE SYSEX-FIXTURE HANGING-FIXTURE\n", argv[0]); return 2; }
    if(geteuid() != 0) { std::fprintf(stderr, "skipped: needs root\n"); return 77; }
    const gid_t group = 0; check(setgroups(1, &group) == 0, "in root's group too, as a login leaves it");
    const std::string worker = argv[1], hostile = argv[2], scan = argv[3];
    std::string pattern = (fs::temp_directory_path() / "oscairn-unprivileged-XXXXXX").string();
    if(!mkdtemp(pattern.data())) return 1;
    struct Gone { fs::path p; ~Gone() { std::error_code e; fs::remove_all(p, e); } } gone{pattern};
    const fs::path top = gone.p;
    try
    {
        // The data folder as a device's root has it, behind a folder only root may enter; the plugin installed in it.
        const auto home = top / "root/oscairn", bundles = home / "Plugins/clap";
        fs::create_directories(bundles); fs::create_directories(home / "Performances");
        fs::permissions(top, fs::perms(0755)); fs::permissions(top / "root", fs::perms::owner_all);
        fs::permissions(home / "Performances", fs::perms(0755));
        const auto installed = [&](const char* from) { const auto to = bundles / fs::path(from).filename(); fs::copy_file(from, to); fs::permissions(to, fs::perms(0755)); return to.string(); };
        const auto fixture = installed(argv[4]), sysex = installed(argv[5]), hanging = installed(argv[6]);
        setenv("OSCAIRN_DATA_HOME", home.c_str(), 1);

        // The audio thread's priority outlives root's: where this process may have it, the worker must.
        const sched_param wanted{70};
        const rlimit most{70, 70};
        std::thread probe; bool realtime = false;
        probe = std::thread([&] { realtime = pthread_setschedparam(pthread_self(), SCHED_FIFO, &wanted) == 0; }); probe.join();
        rlimit was{}; getrlimit(RLIMIT_RTPRIO, &was);
        realtime = realtime && (was.rlim_max >= 70 || setrlimit(RLIMIT_RTPRIO, &most) == 0);
        if(realtime) setrlimit(RLIMIT_RTPRIO, &was);

        auto p = oscairn::loadPluginInWorker(worker, fixture, "org.kick.test.effect", 48000, 64, oscairn::ProcessingMode::Realtime);
        const long pid = p->workerPid();
        const long user = unprivileged(pid, "a worker");
        bool fifo = false;
        for(const auto& t : fs::directory_iterator("/proc/" + std::to_string(pid) + "/task"))
            fifo = fifo || sched_getscheduler(pid_t(std::stol(t.path().filename()))) == SCHED_FIFO;
        if(realtime) check(fifo, "the worker's audio thread is real-time");
        else std::fprintf(stderr, "not checked: this container may not make threads real-time\n");
        struct stat info{};
        check(stat((home / "Performances").c_str(), &info) == 0 && (info.st_mode & 0777) == 0700, "the Performances closed to plugins");

        // State through folders the worker cannot open, the saved files root's, then back into the same worker.
        check(p->setParameter(7, .25), "a parameter set");
        const auto saved = home / "Performances/one/nodes/1";
        p->saveSnapshot(saved.string());
        for(const auto& f : fs::recursive_directory_iterator(home / "Performances"))
            check(stat(f.path().c_str(), &info) == 0 && info.st_uid == 0, "root owns " + f.path().string());
        check(!read(saved / "snapshot").empty(), "the snapshot saved");
        p->setParameter(7, .75);
        p->loadSnapshot(saved.string());
        check(p->parameterValue(7) == .25, "the snapshot's value back: " + std::to_string(p->parameterValue(7)));
        p->saveState((home / "Performances/state").string());
        p->setParameter(7, .75);
        p->loadState((home / "Performances/state").string());
        check(p->parameterValue(7) == .25, "the state's value back: " + std::to_string(p->parameterValue(7)));

        // A crash: the new worker the same user, the record restored.
        kill(pid_t(pid), SIGKILL);
        check(eventually([&] { return p->statistics().restarts > 0 && p->failure().empty(); }), "the worker restarted: " + p->failure());
        check(p->workerPid() != pid && unprivileged(p->workerPid(), "a restarted worker") == user, "the same user after a restart");
        check(p->parameterValue(7) == .25, "the value restored: " + std::to_string(p->parameterValue(7)));

        // Assets: of a file the worker's user owns, not of root's nor another worker's, a hard link included.
        const auto mine = top / "mine.wav", roots = top / "roots.wav", others = top / "others.wav";
        const auto linked = top / "linked.wav";
        for(const auto& f : {mine, roots, others}) std::ofstream(f) << "made";
        fs::create_hard_link(roots, linked);
        setenv("OSCAIRN_TEST_WORKER_HOSTILE", "asset", 1);
        setenv("OSCAIRN_TEST_HOSTILE_ASSETS", (mine.string() + "\n" + roots.string() + "\n" + others.string() + "\n" + linked.string()).c_str(), 1);
        oscairn::assets::Store store(home / "assets");
        auto h = oscairn::loadPluginInWorker(hostile, sysex, "org.oscairn.test.sysex-echo", 48000, 64, oscairn::ProcessingMode::Offline);
        h->setAssets(&store);
        const long second = unprivileged(h->workerPid(), "a second worker");
        check(second != user, "each worker its own user");
        check(chown(mine.c_str(), uid_t(second), gid_t(second)) == 0 && chown(others.c_str(), uid_t(user), gid_t(user)) == 0, "the files given");
        std::istringstream answers(h->parameterText(0, 0)); std::string line;
        check(std::getline(answers, line) && line == "made", "its own file made an asset: " + line);
        for(const char* whose : {"root's", "another worker's", "a link of root's"})
            check(std::getline(answers, line) && line.find("only of its own files") != std::string::npos, std::string(whose) + " refused: " + line);

        // The scan helper, caught inside a plugin that hangs as it is scanned.
        int life[2]; check(pipe(life) == 0, "a pipe");
        const pid_t child = fork();
        if(child == 0)
        {
            setpgid(0, 0); dup2(life[0], 0); close(life[0]); close(life[1]);
            execl(scan.c_str(), scan.c_str(), "--worker", hanging.c_str(), nullptr);
            _exit(127);
        }
        check(eventually([&] { return read("/proc/" + std::to_string(child) + "/maps").find(fs::path(hanging).filename()) != std::string::npos; }), "the scan reached the plugin");
        const long scanner = unprivileged(child, "the scan helper");
        check(scanner != user && scanner != second, "the scan helper no worker's user");
        kill(child, SIGKILL); waitpid(child, nullptr, 0); close(life[0]); close(life[1]);

        // Its extractor still reads a file in a folder only root can open.
        const auto sound = home / "Performances/sound.wav";
        const std::string head("RIFF\x2c\0\0\0WAVEfmt \x10\0\0\0\x01\0\x01\0\x80\xbb\0\0\0\x77\x01\0\x02\0\x10\0data\x08\0\0\0\0\0\0\0\0\0\0\0", 52);
        std::ofstream(sound, std::ios::binary) << head;
        const auto out = top / "fields.json";
        check(std::system(("'" + scan + "' --extract audio '" + sound.string() + "' < /dev/null > '" + out.string() + "'").c_str()) == 0, "the extractor ran");
        check(read(out).find("\"rate\":48000") != std::string::npos, "the file's fields: " + read(out));
    }
    catch(const std::exception& e) { std::fprintf(stderr, "FAIL: %s\n", e.what()); return 1; }
    if(!failures) std::puts("a root engine's plugins run unprivileged");
    return failures ? 1 : 0;
}
