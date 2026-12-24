// SPDX-License-Identifier: AGPL-3.0-or-later
#include "oscairn/discovery.h"
#include <iostream>
#ifdef __linux__
#include <fcntl.h>
#include <sys/resource.h>
#endif
#ifdef _WIN32
#include <fcntl.h>
#include <io.h>
#endif
#if defined(__has_feature)
#if __has_feature(address_sanitizer) || __has_feature(thread_sanitizer) || __has_feature(memory_sanitizer)
#define OSCAIRN_SCAN_SANITIZED 1
#endif
#endif
#if defined(__SANITIZE_ADDRESS__) || defined(__SANITIZE_THREAD__)
#define OSCAIRN_SCAN_SANITIZED 1
#endif
extern "C" int rust_extract(const char* extractor, const char* file); // engine/rust/src/package.rs
int main(int argc,char** argv) {
    try {
        // --extract <extractor> <file>: an item's metadata (RFC 0023 step 4), from an untrusted file.
        const bool extract=argc==4 && std::string(argv[1])=="--extract";
        if(!extract && (argc!=3 || (std::string(argv[1])!="--worker" && std::string(argv[1])!="--presets")))return 2;
#ifdef __linux__
        // The file is opened while its folder can still be reached, then read by that descriptor as the helper's own user.
        std::string file=extract?argv[3]:"";
        if(const int fd=extract?::open(file.c_str(),O_PATH|O_CLOEXEC):-1;fd>=0)file="/proc/self/fd/"+std::to_string(fd);
#else
        const std::string file=extract?argv[3]:"";
#endif
        if(!kick::clap::dropRoot())return 3;
        kick::clap::watchParentPipe(); // end this helper if the launcher dies while a provider hangs
#if defined(__linux__) && !defined(OSCAIRN_SCAN_SANITIZED)
        // Third-party code runs here, as in kick-clap-scan: cap its memory so a runaway scan or
        // preset provider cannot starve the device. macOS does not enforce address-space limits;
        // there only the helper's timeout applies.
        const rlimit cap{1ull<<30,1ull<<30};
        if(setrlimit(RLIMIT_AS,&cap)!=0){std::cerr<<"cannot limit scanner memory\n";return 3;}
#endif
#ifdef _WIN32
        // The same cap, on committed memory, in a Job Object that also ends what a plugin started.
        if(!kick::clap::confineHelper(1ull<<30)){std::cerr<<"cannot limit scanner memory\n";return 3;}
        _setmode(_fileno(stdout),_O_BINARY); // the answer's bytes as they are, no CR added
#endif
        if(extract)return rust_extract(argv[2],file.c_str());
        const auto result=kick::clap::encodeScan(oscairn::inspectPlugin(argv[2],std::string(argv[1])=="--presets"));
        std::cout.write(result.data(),result.size());return 0;
    }catch(const std::exception& e){std::cerr<<e.what()<<'\n';return 1;}
}
