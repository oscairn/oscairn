// SPDX-License-Identifier: AGPL-3.0-or-later
#pragma once
// A small read-only JSON document for the profile and app manifest readers, over the parser the core uses
// (core/control's sheredom json.h). A JSON null and a missing member are both void, as the readers expect.

#include "sheredom/json.h"
#include <algorithm>
#include <charconv>
#include <cstdint>
#include <cstdio>
#include <cstdlib>
#include <memory>
#include <string>
#include <string_view>
#include <vector>

namespace oscairn::standalone::json
{
    struct Member;

    class Value
    {
    public:
        enum class Kind { Void, Bool, Int, Double, String, Array, Object };
        Value() = default;
        Kind kind() const { return kind_; }
        bool isVoid() const { return kind_ == Kind::Void; }
        bool isBool() const { return kind_ == Kind::Bool; }
        bool isInt() const { return kind_ == Kind::Int; }    // a whole number that fits an int
        bool isDouble() const { return kind_ == Kind::Double; }
        bool isString() const { return kind_ == Kind::String; }
        bool isArray() const { return kind_ == Kind::Array; }
        bool isObject() const { return kind_ == Kind::Object; }
        int asInt() const { return int(number_); }
        explicit operator int() const { return asInt(); }
        explicit operator double() const { return number_; }
        explicit operator bool() const { return flag_; }
        double asDouble() const { return number_; }
        bool asBool() const { return flag_; }
        /// A string's text; a number or boolean's text; "" for the rest.
        std::string toString() const;
        const std::vector<Value>& items() const { return items_; }
        size_t size() const { return items_.size(); }
        const std::vector<Member>& members() const { return members_; }
        bool has(std::string_view key) const;
        /// The member `key`; void when this is not an object or has none.
        const Value& operator[](std::string_view key) const;
        /// Whether this is a string equal to `s`.
        bool operator==(std::string_view s) const { return kind_ == Kind::String && text_ == s; }
        /// The array's element `i`; void when this is not an array or has none.
        const Value& operator[](size_t i) const;

        static Value fromTree(const json_value_s* v);

    private:
        Kind kind_ = Kind::Void;
        bool flag_ = false;
        double number_ = 0;
        std::string text_;
        std::vector<Value> items_;
        std::vector<Member> members_;
    };

    struct Member { std::string name; Value value; };

    inline std::string Value::toString() const
    {
        switch(kind_)
        {
            case Kind::String: return text_;
            case Kind::Bool: return flag_ ? "1" : "0";
            case Kind::Int: return std::to_string(int(number_));
            case Kind::Double: { char b[64]; const auto r = std::to_chars(b, b + sizeof b, number_); return {b, r.ptr}; }
            default: return {};
        }
    }

    inline bool Value::has(std::string_view key) const
    {
        for(const auto& m : members_) if(m.name == key) return true;
        return false;
    }

    inline const Value& Value::operator[](std::string_view key) const
    {
        static const Value none;
        for(const auto& m : members_) if(m.name == key) return m.value;
        return none;
    }

    inline const Value& Value::operator[](size_t i) const
    {
        static const Value none;
        return i < items_.size() ? items_[i] : none;
    }

    inline Value Value::fromTree(const json_value_s* v)
    {
        Value out;
        if(!v) return out;
        switch(v->type)
        {
            case json_type_string:
            {
                const auto* s = static_cast<const json_string_s*>(v->payload);
                out.kind_ = Kind::String; out.text_.assign(s->string, s->string_size);
                break;
            }
            case json_type_number:
            {
                const auto* n = static_cast<const json_number_s*>(v->payload);
                const std::string text(n->number, n->number_size);
                out.number_ = std::strtod(text.c_str(), nullptr);
                const bool whole = text.find_first_of(".eE") == std::string::npos;
                out.kind_ = whole && out.number_ >= -2147483648.0 && out.number_ <= 2147483647.0 ? Kind::Int : Kind::Double;
                break;
            }
            case json_type_true: out.kind_ = Kind::Bool; out.flag_ = true; break;
            case json_type_false: out.kind_ = Kind::Bool; break;
            case json_type_array:
                out.kind_ = Kind::Array;
                for(auto* e = static_cast<const json_array_s*>(v->payload)->start; e; e = e->next) out.items_.push_back(fromTree(e->value));
                break;
            case json_type_object:
                out.kind_ = Kind::Object;
                for(auto* e = static_cast<const json_object_s*>(v->payload)->start; e; e = e->next)
                {
                    std::string name(e->name->string, e->name->string_size);
                    Value value = fromTree(e->value);
                    // A repeated name: the last wins, in the first's place.
                    if(auto it = std::find_if(out.members_.begin(), out.members_.end(), [&](const Member& m) { return m.name == name; }); it != out.members_.end()) it->value = std::move(value);
                    else out.members_.push_back({std::move(name), std::move(value)});
                }
                break;
            default: break; // null: void
        }
        return out;
    }

    /// Parses an object or an array (as the readers need); false when the text is not valid JSON or is anything else.
    inline bool parse(std::string_view text, Value& out)
    {
        const std::unique_ptr<json_value_s, decltype(&std::free)> doc{json_parse(text.data(), text.size()), &std::free};
        if(!doc || (doc->type != json_type_object && doc->type != json_type_array)) return false;
        out = Value::fromTree(doc.get());
        return true;
    }

    inline void quote(std::string_view text, std::string& out)
    {
        out += '"';
        for(const unsigned char c : text)
        {
            if(c == '"' || c == '\\') { out += '\\'; out += char(c); }
            else if(c < 0x20) { char b[8]; std::snprintf(b, sizeof b, "\\u%04x", c); out += b; }
            else out += char(c);
        }
        out += '"';
    }

    /// The value as one line of JSON.
    inline void write(const Value& v, std::string& out)
    {
        switch(v.kind())
        {
            case Value::Kind::Void: out += "null"; break;
            case Value::Kind::Bool: out += v.asBool() ? "true" : "false"; break;
            case Value::Kind::Int: case Value::Kind::Double: out += v.toString(); break;
            case Value::Kind::String: quote(v.toString(), out); break;
            case Value::Kind::Array:
            {
                out += '[';
                bool first = true;
                for(const auto& e : v.items()) { if(!first) out += ','; first = false; write(e, out); }
                out += ']';
                break;
            }
            case Value::Kind::Object:
            {
                out += '{';
                bool first = true;
                for(const auto& m : v.members()) { if(!first) out += ','; first = false; quote(m.name, out); out += ':'; write(m.value, out); }
                out += '}';
                break;
            }
        }
    }
}
