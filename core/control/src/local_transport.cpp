// SPDX-License-Identifier: AGPL-3.0-or-later
#include "local_transport.h"

#include <algorithm>
#include <array>
#include <cerrno>
#include <climits>
#include <cstring>
#include <filesystem>
#include <thread>
#ifdef _WIN32
#include <afunix.h>
#include <aclapi.h>
#include <sddl.h>
#include <atomic>
#include <memory>
#include <vector>
#else
#include <fcntl.h>
#include <sys/socket.h>
#include <sys/stat.h>
#include <sys/uio.h>
#include <sys/un.h>
#include <unistd.h>
#endif

namespace oscairn::local
{
    namespace
    {
        sockaddr_un address(const std::string& path)
        {
            sockaddr_un result{};
#ifdef _WIN32
            const bool absolute=!path.empty() && std::filesystem::path(path).is_absolute();
#else
            const bool absolute=!path.empty() && path.front()=='/';
#endif
            if(!absolute || path.find('\0')!=std::string::npos || path.size()>=sizeof(result.sun_path))
                throw std::invalid_argument("Unix socket requires an absolute path that fits sun_path");
            result.sun_family=AF_UNIX;
            std::memcpy(result.sun_path,path.c_str(),path.size()+1);
            return result;
        }
#ifdef _WIN32
        void startup()
        {
            static const int failed=[]{WSADATA data;return WSAStartup(MAKEWORD(2,2),&data);}();
            if(failed)throw std::system_error(failed,std::system_category(),"WSAStartup");
        }
        [[noreturn]] void win32Error(const char* operation)
        { throw std::system_error(int(GetLastError()),std::system_category(),operation); }
        // shortcut: paths are taken as UTF-8 here and passed to sun_path as they are; a non-ASCII path may not name the same
        // file to both, so the runtime folder should stay ASCII until this is checked on a machine with such a user name.
        std::wstring wide(const std::string& text)
        {
            if(text.empty())return {};
            const int n=MultiByteToWideChar(CP_UTF8,0,text.data(),int(text.size()),nullptr,0);
            if(n<=0)win32Error("path to UTF-16");
            std::wstring result(size_t(n),L'\0');
            MultiByteToWideChar(CP_UTF8,0,text.data(),int(text.size()),result.data(),n);
            return result;
        }
        std::string narrow(const std::wstring& text)
        {
            if(text.empty())return {};
            const int n=WideCharToMultiByte(CP_UTF8,0,text.data(),int(text.size()),nullptr,0,nullptr,nullptr);
            if(n<=0)win32Error("path to UTF-8");
            std::string result(size_t(n),'\0');
            WideCharToMultiByte(CP_UTF8,0,text.data(),int(text.size()),result.data(),n,nullptr,nullptr);
            return result;
        }
        struct Handle
        {
            HANDLE h=INVALID_HANDLE_VALUE;
            ~Handle(){if(h!=INVALID_HANDLE_VALUE && h)CloseHandle(h);}
        };
        struct Local { HLOCAL p=nullptr; ~Local(){if(p)LocalFree(p);} };
        // This process's user, as a SID and in SDDL's string form.
        const std::vector<BYTE>& userSid()
        {
            static const std::vector<BYTE> sid=[]{
                Handle token;
                if(!OpenProcessToken(GetCurrentProcess(),TOKEN_QUERY,&token.h))win32Error("OpenProcessToken");
                DWORD size=0;GetTokenInformation(token.h,TokenUser,nullptr,0,&size);
                std::vector<BYTE> info(size);
                if(!GetTokenInformation(token.h,TokenUser,info.data(),size,&size))win32Error("GetTokenInformation");
                const PSID user=reinterpret_cast<TOKEN_USER*>(info.data())->User.Sid;
                const auto* bytes=static_cast<const BYTE*>(user);
                return std::vector<BYTE>(bytes,bytes+GetLengthSid(user));}();
            return sid;
        }
        std::wstring userSddl()
        {
            Local text;
            if(!ConvertSidToStringSidW(PSID(userSid().data()),reinterpret_cast<LPWSTR*>(&text.p)))win32Error("ConvertSidToStringSid");
            return static_cast<const wchar_t*>(text.p);
        }
        // A security descriptor from SDDL: the user and SYSTEM only (the same as 0700 and 0600; nothing else inherited).
        struct Descriptor
        {
            Local sd;
            explicit Descriptor(const std::wstring& sddl)
            {
                if(!ConvertStringSecurityDescriptorToSecurityDescriptorW(sddl.c_str(),SDDL_REVISION_1,&sd.p,nullptr))win32Error("security descriptor");
            }
            PACL dacl()const
            {
                BOOL present=FALSE,defaulted=FALSE;PACL acl=nullptr;
                if(!GetSecurityDescriptorDacl(PSECURITY_DESCRIPTOR(sd.p),&present,&acl,&defaulted) || !present)win32Error("security descriptor DACL");
                return acl;
            }
        };
        // Owned by this user, and nobody but it and SYSTEM is allowed anything (inherit-only entries too: they reach the endpoint).
        bool privateToUser(const std::wstring& directory)
        {
            PSID owner=nullptr;PACL dacl=nullptr;Local sd;
            if(GetNamedSecurityInfoW(directory.c_str(),SE_FILE_OBJECT,OWNER_SECURITY_INFORMATION|DACL_SECURITY_INFORMATION,&owner,nullptr,&dacl,nullptr,&sd.p)!=ERROR_SUCCESS)
                return false;
            const PSID user=PSID(userSid().data());
            if(!owner || !EqualSid(owner,user) || !dacl)return false; // no DACL: everyone has every right
            BYTE systemSid[SECURITY_MAX_SID_SIZE];DWORD size=sizeof systemSid;
            if(!CreateWellKnownSid(WinLocalSystemSid,nullptr,systemSid,&size))return false;
            for(DWORD i=0;i<dacl->AceCount;++i)
            {
                void* entry=nullptr;
                if(!GetAce(dacl,i,&entry))return false;
                const auto* header=static_cast<const ACE_HEADER*>(entry);
                if(header->AceType==ACCESS_DENIED_ACE_TYPE)continue;
                if(header->AceType!=ACCESS_ALLOWED_ACE_TYPE)return false; // object, callback and the rest: not ours to judge
                const PSID who=PSID(&static_cast<const ACCESS_ALLOWED_ACE*>(entry)->SidStart);
                if(!EqualSid(who,user) && !EqualSid(who,PSID(systemSid)))return false;
            }
            return true;
        }
        // The endpoint itself, not what its reparse point would lead to.
        HANDLE openEndpoint(const std::wstring& path,DWORD access)
        {
            return CreateFileW(path.c_str(),access,FILE_SHARE_READ|FILE_SHARE_WRITE|FILE_SHARE_DELETE,nullptr,OPEN_EXISTING,
                               FILE_FLAG_OPEN_REPARSE_POINT|FILE_FLAG_BACKUP_SEMANTICS,nullptr);
        }
        Identity identityOf(HANDLE file)
        {
            BY_HANDLE_FILE_INFORMATION info{};
            if(!GetFileInformationByHandle(file,&info))win32Error("endpoint identity");
            return {info.dwVolumeSerialNumber,(std::uint64_t(info.nFileIndexHigh)<<32)|info.nFileIndexLow};
        }
        Socket newSocket()
        {
            startup();
            const Socket s=WSASocketW(AF_UNIX,SOCK_STREAM,0,nullptr,0,WSA_FLAG_NO_HANDLE_INHERIT);
            if(s==none)systemError("socket");
            return s;
        }
#else
        void closeOnExec(int fd){const int flags=fcntl(fd,F_GETFD);if(flags>=0)fcntl(fd,F_SETFD,flags|FD_CLOEXEC);}
        // One byte with a descriptor riding on it (SCM_RIGHTS): apps.connect's connection.
        ssize_t sendDescriptor(int fd,const char* p,int passed)
        {
            iovec io{const_cast<char*>(p),1};
            alignas(cmsghdr) char control[CMSG_SPACE(sizeof(int))]{};
            msghdr message{};message.msg_iov=&io;message.msg_iovlen=1;message.msg_control=control;message.msg_controllen=sizeof control;
            auto* header=CMSG_FIRSTHDR(&message);
            header->cmsg_level=SOL_SOCKET;header->cmsg_type=SCM_RIGHTS;header->cmsg_len=CMSG_LEN(sizeof(int));
            std::memcpy(CMSG_DATA(header),&passed,sizeof(int));
#ifdef MSG_NOSIGNAL
            return ::sendmsg(fd,&message,MSG_NOSIGNAL);
#else
            return ::sendmsg(fd,&message,0);
#endif
        }
#endif
    }

#ifdef _WIN32
    std::error_code lastError(){return {WSAGetLastError(),std::system_category()};}
    bool again(){return WSAGetLastError()==WSAEWOULDBLOCK;}
    bool interrupted(){return false;}
    void closeSocket(Socket s){if(s!=none)::closesocket(s);}
    void configure(Socket fd)
    {
        u_long yes=1;
        if(::ioctlsocket(fd,FIONBIO,&yes)!=0)systemError("configure socket");
        if(!SetHandleInformation(reinterpret_cast<HANDLE>(fd),HANDLE_FLAG_INHERIT,0))win32Error("configure socket");
    }
#else
    std::error_code lastError(){return {errno,std::generic_category()};}
    bool again(){return errno==EAGAIN || errno==EWOULDBLOCK;}
    bool interrupted(){return errno==EINTR;}
    void closeSocket(Socket s){if(s!=none)::close(s);}
    void configure(Socket fd)
    {
        const int status=fcntl(fd,F_GETFL), flags=fcntl(fd,F_GETFD);
        if(status<0 || flags<0 || fcntl(fd,F_SETFL,status|O_NONBLOCK)<0 || fcntl(fd,F_SETFD,flags|FD_CLOEXEC)<0)
            systemError("configure socket");
#ifdef SO_NOSIGPIPE
        // An accepted socket has it from the listener already. Set again once its client has
        // closed (which it may do before it is accepted), macOS refuses with EINVAL: what counts is that it is on.
        int yes=1,on=0;socklen_t size=sizeof(on);
        if(setsockopt(fd,SOL_SOCKET,SO_NOSIGPIPE,&yes,sizeof(yes))<0 && (getsockopt(fd,SOL_SOCKET,SO_NOSIGPIPE,&on,&size)<0 || !on))
            systemError("SO_NOSIGPIPE");
#endif
    }
#endif
    void systemError(const char* operation){throw std::system_error(lastError(),operation);}

    std::ptrdiff_t sendBytes(Socket fd,const char* p,size_t n)
    {
#ifdef _WIN32
        return ::send(fd,p,int(std::min<size_t>(n,INT_MAX)),0);
#elif defined(MSG_NOSIGNAL)
        return ::send(fd,p,n,MSG_NOSIGNAL);
#else
        return ::send(fd,p,n,0);
#endif
    }

    int poll(pollfd* fds,size_t count,int timeoutMs)
    {
#ifdef _WIN32
        // WSAPoll refuses an empty set at once rather than waiting, and a `none` entry is no socket.
        std::vector<pollfd> live;std::vector<size_t> at;
        for(size_t i=0;i<count;++i){fds[i].revents=0;if(fds[i].fd!=none){live.push_back(fds[i]);at.push_back(i);}}
        if(live.empty()){if(timeoutMs>0)std::this_thread::sleep_for(std::chrono::milliseconds(timeoutMs));return 0;}
        const int result=::WSAPoll(live.data(),ULONG(live.size()),timeoutMs);
        for(size_t i=0;i<live.size();++i)fds[at[i]].revents=live[i].revents;
        return result;
#else
        return ::poll(fds,nfds_t(count),timeoutMs);
#endif
    }

    void waitFor(Socket fd,short events,Clock::time_point deadline)
    {
        for(;;)
        {
            const auto left=std::chrono::duration_cast<std::chrono::milliseconds>(deadline-Clock::now()).count();
            if(left<0)throw Timeout();
            pollfd p{fd,events,0};
            const auto result=local::poll(&p,1,static_cast<int>(std::min<int64_t>(left+1,60000)));
            if(result<0 && interrupted())continue;
            if(result<0)systemError("poll");
            if(result==0)continue;
            // Read buffered data before treating a simultaneous hangup as EOF.
            if(p.revents&events)return;
            if(p.revents&(POLLERR|POLLHUP|POLLNVAL))throw std::runtime_error("Local RPC disconnected");
        }
    }

    Socket listen(const std::string& path,int backlog,Identity& identity)
    {
        const auto addr=address(path);
#ifdef _WIN32
        const auto file=wide(path);
        const auto directory=std::filesystem::path(file).parent_path().wstring();
        const DWORD parent=GetFileAttributesW(directory.c_str());
        if(parent==INVALID_FILE_ATTRIBUTES)win32Error("socket parent directory");
        if(!(parent&FILE_ATTRIBUTE_DIRECTORY) || (parent&FILE_ATTRIBUTE_REPARSE_POINT) || !privateToUser(directory))
            throw std::runtime_error("Socket parent must be a private directory owned by this user: " + narrow(directory));
        if(GetFileAttributesW(file.c_str())!=INVALID_FILE_ATTRIBUTES)throw std::runtime_error("Socket path already exists; refusing to replace it: " + path);
        if(const auto error=GetLastError();error!=ERROR_FILE_NOT_FOUND)throw std::system_error(int(error),std::system_category(),"socket path");
        const Socket fd=newSocket();
        try
        {
            configure(fd);
            if(::bind(fd,reinterpret_cast<const sockaddr*>(&addr),sizeof(addr))!=0)throw BindFailed(lastError(),"bind Unix socket " + path);
            // As chmod 0600: the endpoint's own DACL, the user and SYSTEM only, whatever its folder would pass on.
            Handle endpoint{openEndpoint(file,READ_CONTROL|WRITE_DAC|FILE_READ_ATTRIBUTES)};
            if(endpoint.h==INVALID_HANDLE_VALUE)win32Error("open bound socket");
            identity=identityOf(endpoint.h);
            const Descriptor only(L"D:P(A;;FA;;;"+userSddl()+L")(A;;FA;;;SY)");
            if(const auto error=SetSecurityInfo(endpoint.h,SE_FILE_OBJECT,DACL_SECURITY_INFORMATION|PROTECTED_DACL_SECURITY_INFORMATION,nullptr,nullptr,only.dacl(),nullptr);error!=ERROR_SUCCESS)
                throw std::system_error(int(error),std::system_category(),"restrict Unix socket");
            if(::listen(fd,backlog)!=0)systemError("listen Unix socket");
        }
        catch(...){closeSocket(fd);throw;}
        return fd;
#else
        struct stat parent{},existing{};
        const auto directory=std::filesystem::path(path).parent_path().string();
        if(lstat(directory.c_str(),&parent)<0)systemError("socket parent directory");
        if(!S_ISDIR(parent.st_mode) || parent.st_uid!=geteuid() || (parent.st_mode&077)!=0)
            throw std::runtime_error("Socket parent must be a private directory owned by this user: " + directory);
        if(lstat(path.c_str(),&existing)==0)throw std::runtime_error("Socket path already exists; refusing to replace it: " + path);
        if(errno!=ENOENT)systemError("socket path");
        const int fd=::socket(AF_UNIX,SOCK_STREAM,0);
        if(fd<0)systemError("socket");
        try
        {
            configure(fd);
            if(::bind(fd,reinterpret_cast<const sockaddr*>(&addr),sizeof(addr))<0)throw BindFailed(lastError(),"bind Unix socket " + path);
            if(lstat(path.c_str(),&existing)<0)systemError("stat bound socket");
            identity={std::uint64_t(existing.st_dev),std::uint64_t(existing.st_ino)};
            if(::chmod(path.c_str(),0600)<0 || ::listen(fd,backlog)<0)systemError("listen Unix socket");
        }
        catch(...){::close(fd);throw;}
        return fd;
#endif
    }

    void removeEndpoint(const std::string& path,const Identity& identity)
    {
        if(path.empty())return;
#ifdef _WIN32
        // Checked and deleted through one handle: nothing put in its place meanwhile is removed.
        Handle endpoint{openEndpoint(wide(path),DELETE|FILE_READ_ATTRIBUTES)};
        if(endpoint.h==INVALID_HANDLE_VALUE)return;
        FILE_ATTRIBUTE_TAG_INFO tag{};
        if(!GetFileInformationByHandleEx(endpoint.h,FileAttributeTagInfo,&tag,sizeof tag) || tag.ReparseTag!=IO_REPARSE_TAG_AF_UNIX)return;
        const auto found=identityOf(endpoint.h);
        if(found.device!=identity.device || found.file!=identity.file)return;
        FILE_DISPOSITION_INFO gone{TRUE};
        SetFileInformationByHandle(endpoint.h,FileDispositionInfo,&gone,sizeof gone);
#else
        struct stat info{};
        if(lstat(path.c_str(),&info)==0 && S_ISSOCK(info.st_mode) && std::uint64_t(info.st_dev)==identity.device && std::uint64_t(info.st_ino)==identity.file)
            ::unlink(path.c_str());
#endif
    }

    void makePrivateDirectory(const std::string& path)
    {
#ifdef _WIN32
        const auto user=userSddl();
        const Descriptor only(L"O:"+user+L"D:P(A;OICI;FA;;;"+user+L")(A;OICI;FA;;;SY)");
        SECURITY_ATTRIBUTES attributes{sizeof attributes,only.sd.p,FALSE};
        if(!CreateDirectoryW(wide(path).c_str(),&attributes))win32Error("make private directory");
#else
        if(::mkdir(path.c_str(),0700)<0 || ::chmod(path.c_str(),0700)<0)systemError("make private directory"); // chmod: past the umask
#endif
    }

#ifdef _WIN32
    int writePrivateFile(const std::wstring& path,std::string_view contents)
    {
        const auto user=userSddl();
        const Descriptor only(L"O:"+user+L"D:P(A;;FA;;;"+user+L")(A;;FA;;;SY)");
        SECURITY_ATTRIBUTES attributes{sizeof attributes,only.sd.p,FALSE};
        Handle file;
        file.h=CreateFileW(path.c_str(),GENERIC_WRITE,0,&attributes,CREATE_NEW,FILE_ATTRIBUTE_NORMAL,nullptr);
        if(file.h==INVALID_HANDLE_VALUE)return -1;
        DWORD written=0;
        return WriteFile(file.h,contents.data(),DWORD(contents.size()),&written,nullptr) && written==contents.size() && FlushFileBuffers(file.h)?1:0;
    }
    bool privateFile(const std::wstring& path){return privateToUser(path);}
#endif

    Socket connect(const std::string& path,unsigned timeoutMs)
    {
        const auto addr=address(path);
#ifdef _WIN32
        const Socket fd=newSocket();
#else
        const int fd=::socket(AF_UNIX,SOCK_STREAM,0);if(fd<0)systemError("socket");
#endif
        try
        {
            configure(fd);
            if(::connect(fd,reinterpret_cast<const sockaddr*>(&addr),sizeof(addr))!=0)
            {
#ifndef _WIN32
                if(errno!=EINPROGRESS && !again())systemError("connect Unix socket");
#else
                if(!again())systemError("connect Unix socket");
#endif
                waitFor(fd,POLLOUT,Clock::now()+std::chrono::milliseconds(timeoutMs));
#ifdef _WIN32
                int error=0,size=sizeof(error);
#else
                int error=0;socklen_t size=sizeof(error);
#endif
                if(getsockopt(fd,SOL_SOCKET,SO_ERROR,reinterpret_cast<char*>(&error),&size)!=0)systemError("connect status");
                if(error)throw std::system_error(error,lastError().category(),"connect Unix socket");
            }
        }
        catch(...){closeSocket(fd);throw;}
        return fd;
    }

#ifdef _WIN32
    namespace
    {
        // A fresh endpoint path of this process's in this user's temporary folder.
        std::string temporaryEndpoint()
        {
            wchar_t folder[MAX_PATH+1];
            const DWORD length=GetTempPathW(MAX_PATH+1,folder);
            if(!length || length>MAX_PATH)win32Error("temporary folder");
            static std::atomic<unsigned> serial{0};
            return narrow(folder)+"oscairn-"+std::to_string(GetCurrentProcessId())+"-"+std::to_string(serial++)+"-"+std::to_string(GetTickCount64())+".sock";
        }
    }

    Socket listenForChild(std::string& path)
    {
        path=temporaryEndpoint();
        const auto addr=address(path);
        const Socket listener=newSocket();
        try
        {
            if(::bind(listener,reinterpret_cast<const sockaddr*>(&addr),sizeof(addr))!=0 || ::listen(listener,4)!=0)systemError("child listener");
            configure(listener);
        }
        catch(...){closeSocket(listener);DeleteFileW(wide(path).c_str());throw;}
        return listener;
    }

    Socket acceptChild(Socket listener,const std::string& path,unsigned long pid,void* process,unsigned timeoutMs)
    {
        struct Gone { Socket listener; const std::string& path; ~Gone(){closeSocket(listener);DeleteFileW(wide(path).c_str());} } gone{listener,path};
        const auto deadline=Clock::now()+std::chrono::milliseconds(timeoutMs);
        for(;;)
        {
            if(WaitForSingleObject(process,0)==WAIT_OBJECT_0)throw std::runtime_error("the child process exited before it connected");
            if(Clock::now()>deadline)throw Timeout();
            pollfd p{listener,POLLIN,0};
            if(local::poll(&p,1,20)<=0)continue;
            const Socket accepted=::accept(listener,nullptr,nullptr);
            if(accepted==none)continue;
            // Another process of this user could connect first: only the child's connection is taken.
            ULONG peer=0;DWORD bytes=0;
            if(::WSAIoctl(accepted,SIO_AF_UNIX_GETPEERPID,nullptr,0,&peer,sizeof peer,&bytes,nullptr,nullptr)==0 && peer==pid)
            {
                try{configure(accepted);}catch(...){closeSocket(accepted);throw;}
                return accepted;
            }
            closeSocket(accepted);
        }
    }
#endif

    void socketPair(Socket (&ends)[2])
    {
#ifdef _WIN32
        const auto path=temporaryEndpoint();
        const auto addr=address(path);
        const Socket listener=newSocket();
        Socket client=none,accepted=none;
        try
        {
            if(::bind(listener,reinterpret_cast<const sockaddr*>(&addr),sizeof(addr))!=0 || ::listen(listener,1)!=0)systemError("socket pair");
            client=newSocket();
            if(::connect(client,reinterpret_cast<const sockaddr*>(&addr),sizeof(addr))!=0)systemError("socket pair connect");
            accepted=::accept(listener,nullptr,nullptr);
            if(accepted==none)systemError("socket pair accept");
            // Another process of this user could have connected first: the end kept must be our own.
            ULONG peer=0;DWORD bytes=0;
            if(::WSAIoctl(accepted,SIO_AF_UNIX_GETPEERPID,nullptr,0,&peer,sizeof peer,&bytes,nullptr,nullptr)!=0)systemError("socket pair peer");
            if(peer!=GetCurrentProcessId())throw std::runtime_error("socket pair: another process connected");
            configure(client);configure(accepted);
        }
        catch(...){closeSocket(listener);closeSocket(client);closeSocket(accepted);DeleteFileW(wide(path).c_str());throw;}
        closeSocket(listener);DeleteFileW(wide(path).c_str());
        ends[0]=accepted;ends[1]=client;
#else
        int fds[2];
        if(::socketpair(AF_UNIX,SOCK_STREAM,0,fds)<0)systemError("socketpair");
        try{configure(fds[0]);configure(fds[1]);}catch(...){::close(fds[0]);::close(fds[1]);throw;}
        ends[0]=fds[0];ends[1]=fds[1];
#endif
    }

    Stream::Stream(Socket socket,bool takes):fd(socket),takesDescriptors(takes)
    {
        try { configure(fd); } catch(...) { closeSocket(fd); fd=none; throw; }
    }
    void Stream::close()
    {
        closeSocket(fd);
        fd=none;input.clear();output.clear();sent=0;
        for(const auto& d:descriptors)closeSocket(d.second);
        for(Socket d:received)closeSocket(d);
        descriptors.clear();received.clear();
    }
    size_t Stream::queue(std::string_view line)
    {
        if(line.size()+1>maxQueuedBytes-(output.size()-sent))
            throw std::runtime_error("Local RPC output queue full");
        if(sent){output.erase(0,sent);for(auto& d:descriptors)d.first-=sent;sent=0;}
        const auto at=output.size();
        output.append(line);output+='\n';
        return at;
    }
    void Stream::flush()
    {
        size_t budget=65536;
        while(fd!=none && sent<output.size() && budget)
        {
            size_t n=std::min(budget,output.size()-sent);Socket passed=none;
            if(!descriptors.empty())
            {
                if(descriptors.front().first==sent){passed=descriptors.front().second;n=1;}
                else n=std::min(n,descriptors.front().first-sent);
            }
#ifdef _WIN32
            if(passed!=none)throw std::logic_error("Handing a connection over is not on Windows yet");
            const auto written=sendBytes(fd,output.data()+sent,n);
#else
            const auto written=passed<0?sendBytes(fd,output.data()+sent,n):sendDescriptor(fd,output.data()+sent,passed);
#endif
            if(written<0 && interrupted())continue;
            if(written<0 && again())return;
            if(written<=0)throw std::runtime_error("Local RPC write disconnected");
            if(passed!=none){closeSocket(passed);descriptors.pop_front();}
            sent+=static_cast<size_t>(written);budget-=static_cast<size_t>(written);
        }
        if(sent==output.size()){output.clear();sent=0;}
    }
    bool Stream::read(size_t limit)
    {
        if(eof)return false;
        if(input.size()>=limit)throw std::runtime_error("Local RPC message too large");
        std::array<char,4096> buffer;
        const size_t want=std::min(buffer.size(),limit-input.size());
#ifdef _WIN32
        const int n=::recv(fd,buffer.data(),int(want),0);
        if(n<0 && again())return false;
        if(n<0)systemError("recv");
#else
        iovec io{buffer.data(),want};
        alignas(cmsghdr) char control[CMSG_SPACE(4*sizeof(int))];
        msghdr message{};
        ssize_t n;
        do
        {
            message=msghdr{};message.msg_iov=&io;message.msg_iovlen=1;message.msg_control=control;message.msg_controllen=sizeof control;
#ifdef MSG_CMSG_CLOEXEC
            n=::recvmsg(fd,&message,MSG_CMSG_CLOEXEC);
#else
            n=::recvmsg(fd,&message,0);
#endif
        } while(n<0 && errno==EINTR);
        if(n<0 && again())return false;
        if(n<0)systemError("recv");
        if(message.msg_controllen>0)
            for(auto* header=CMSG_FIRSTHDR(&message);header;header=CMSG_NXTHDR(&message,header))
                if(header->cmsg_level==SOL_SOCKET && header->cmsg_type==SCM_RIGHTS)
                    for(size_t i=0;i<(header->cmsg_len-CMSG_LEN(0))/sizeof(int);++i)
                    {
                        int passed;std::memcpy(&passed,CMSG_DATA(header)+i*sizeof(int),sizeof(int));
                        closeOnExec(passed);
                        if(takesDescriptors && received.size()<8)received.push_back(passed);else ::close(passed);
                    }
#endif
        if(n==0){eof=true;return false;}
        input.append(buffer.data(),static_cast<size_t>(n));return true;
    }
    bool Stream::line(std::string& result)
    {
        const auto newline=input.find('\n');
        if(newline==std::string::npos)return false;
        result=input.substr(0,newline);input.erase(0,newline+1);return true;
    }
}
