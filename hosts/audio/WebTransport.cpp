// SPDX-License-Identifier: AGPL-3.0-or-later
// Package repositories on the web (RFC 0031) through libcurl on Linux, which verifies certificates
// against the system's CA bundle; macOS has WebTransport_mac.mm. Every byte fetched is checked by its
// hash and signature in the core.
#include "WebTransport.h"
#include "oscairn/repository.h"
#include <curl/curl.h>
#include <memory>
#include <stdexcept>
#include <string>

namespace oscairn::host
{
    namespace
    {
        struct Download
        {
            const std::function<bool(int, const char*, size_t)>& sink;
            CURL* easy;
        };

        size_t received(char* data, size_t size, size_t count, void* user)
        {
            auto& d = *static_cast<Download*>(user);
            long status = 0;
            curl_easy_getinfo(d.easy, CURLINFO_RESPONSE_CODE, &status);
            // Returning less than was given stops the transfer: the sink had enough.
            return d.sink(int(status), data, size * count) ? size * count : 0;
        }
    }

    void useWebTransport()
    {
        repository::setTransport([](const std::string& url, uint64_t from, const std::function<bool(int, const char*, size_t)>& sink) {
            static const bool initialized = curl_global_init(CURL_GLOBAL_DEFAULT) == CURLE_OK;
            if(!initialized) throw std::runtime_error("cannot start libcurl");
            const std::unique_ptr<CURL, decltype(&curl_easy_cleanup)> easy(curl_easy_init(), &curl_easy_cleanup);
            if(!easy) throw std::runtime_error("cannot start libcurl");
            Download download{sink, easy.get()};
            curl_easy_setopt(easy.get(), CURLOPT_URL, url.c_str());
            curl_easy_setopt(easy.get(), CURLOPT_CONNECTTIMEOUT_MS, 15000L);
            curl_easy_setopt(easy.get(), CURLOPT_FOLLOWLOCATION, 1L); // release downloads redirect to another host
            curl_easy_setopt(easy.get(), CURLOPT_MAXREDIRS, 5L);
            curl_easy_setopt(easy.get(), CURLOPT_NOSIGNAL, 1L);
#if LIBCURL_VERSION_NUM >= 0x075500
            curl_easy_setopt(easy.get(), CURLOPT_PROTOCOLS_STR, "http,https");
            curl_easy_setopt(easy.get(), CURLOPT_REDIR_PROTOCOLS_STR, "http,https");
#endif
            if(from) curl_easy_setopt(easy.get(), CURLOPT_RANGE, (std::to_string(from) + "-").c_str());
            curl_easy_setopt(easy.get(), CURLOPT_WRITEFUNCTION, &received);
            curl_easy_setopt(easy.get(), CURLOPT_WRITEDATA, &download);
            const auto result = curl_easy_perform(easy.get());
            long status = 0;
            curl_easy_getinfo(easy.get(), CURLINFO_RESPONSE_CODE, &status);
            // A sink that stopped the transfer is not a failure; one that could not reach the server is.
            if(result != CURLE_OK && result != CURLE_WRITE_ERROR) throw std::runtime_error("cannot reach " + url);
            return int(status);
        });
    }
}
