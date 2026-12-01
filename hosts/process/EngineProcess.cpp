// SPDX-License-Identifier: AGPL-3.0-or-later
#include "EngineProcess.h"
#include "oscairn/local_socket.h"
#include <algorithm>
#include <cerrno>
#include <chrono>
#include <csignal>
#include <cstdlib>
#include <filesystem>
#include <fcntl.h>
#include <iomanip>
#include <spawn.h>
#include <sstream>
#include <stdexcept>
#include <sys/file.h>
#include <sys/stat.h>
#include <sys/wait.h>
#include <thread>
#include <unistd.h>

extern char** environ;
namespace oscairn::host
{
    namespace
    {
        namespace fs=std::filesystem;
        [[noreturn]] void error(const std::string& operation)
        {throw std::system_error(errno,std::generic_category(),operation);}
        struct Descriptor
        {
            int fd=-1;
            explicit Descriptor(int value=-1):fd(value){}
            ~Descriptor(){if(fd>=0)::close(fd);}
            int release(){const auto value=fd;fd=-1;return value;}
            Descriptor(const Descriptor&)=delete;
        };
        void privateDirectory(const std::string& path,bool create)
        {
            if(!fs::path(path).is_absolute())throw std::invalid_argument("Engine runtime directory must be absolute");
            if(create && ::mkdir(path.c_str(),0700)<0 && errno!=EEXIST)error("create engine runtime directory "+path);
            struct stat info{};
            if(::lstat(path.c_str(),&info)<0)error("engine runtime directory "+path);
            if(!S_ISDIR(info.st_mode) || info.st_uid!=geteuid() || (info.st_mode&077))
                throw std::runtime_error("Engine runtime directory must be private and owned by this user: "+path);
        }
        int privateFile(const std::string& path,int flags)
        {
            Descriptor file(::open(path.c_str(),flags|O_CREAT|O_CLOEXEC|O_NOFOLLOW,0600));
            if(file.fd<0)error("open engine file "+path);
            struct stat info{};
            if(::fstat(file.fd,&info)<0)error("stat engine file "+path);
            if(!S_ISREG(info.st_mode) || info.st_uid!=geteuid() || (info.st_mode&077) || info.st_nlink!=1)
                throw std::runtime_error("Engine lock/log must be a private regular file: "+path);
            return file.release();
        }
        bool lock(int fd)
        {
            if(::flock(fd,LOCK_EX|LOCK_NB)==0)return true;
            if(errno==EWOULDBLOCK || errno==EAGAIN)return false;
            error("lock engine file");
        }
        bool connect(LocalClient& client,const std::string& path)
        {
            try{client.connect(path,100);return true;}
            catch(const std::system_error& e)
            {
                if(e.code().value()==ENOENT || e.code().value()==ECONNREFUSED)return false;
                throw;
            }
        }
    }
    EngineLease::EngineLease(const std::string& path)
    {
        privateDirectory(fs::path(path).parent_path().string(),false);
        Descriptor lease(privateFile(path+".lock",O_RDWR));
        if(!lock(lease.fd))throw std::runtime_error("Engine already running or starting: "+path);
        struct stat before{};
        if(::lstat(path.c_str(),&before)==0)
        {
            if(!S_ISSOCK(before.st_mode))throw std::runtime_error("Refusing to remove a non-socket endpoint: "+path);
            LocalClient probe;
            if(connect(probe,path))throw std::runtime_error("A server already owns this endpoint: "+path);
            struct stat after{};
            if(::lstat(path.c_str(),&after)==0)
            {
                if(before.st_dev!=after.st_dev || before.st_ino!=after.st_ino || !S_ISSOCK(after.st_mode))
                    throw std::runtime_error("Engine endpoint changed during startup: "+path);
                if(::unlink(path.c_str())<0)error("remove stale engine socket "+path);
            }
            else if(errno!=ENOENT)error("recheck stale engine socket "+path);
        }
        else if(errno!=ENOENT)error("check engine socket "+path);
        const auto owner=std::to_string(getpid())+'\n';
        if(::ftruncate(lease.fd,0)<0 || ::write(lease.fd,owner.data(),owner.size())!=static_cast<ssize_t>(owner.size()))
            error("record engine pid");
        lock_=lease.release();
    }
    EngineLease::~EngineLease(){if(lock_>=0)::close(lock_);}
}
