// swt::edl 迷你 JSON 解析器（Qt-free）—— 仅实现 DynamicSuper/Firehose VIP 需要的子集。
#pragma once

#include "types.h"
#include "qtcompat.h"

#include <vector>
#include <string>
#include <memory>
#include <cctype>
#include <fstream>
#include <sstream>
#include <algorithm>

namespace swt::edl {

class QJsonObject;
class QJsonArray;

struct QJsonValue {
    enum Type { Null, Bool, Double, String, Array, Object };
    Type type = Null;
    bool boolValue = false;
    double numValue = 0.0;
    std::string strValue;
    std::shared_ptr<std::vector<QJsonValue>> arrayValue;
    std::shared_ptr<std::unordered_map<std::string, QJsonValue>> objectValue;

    bool isNull() const { return type == Null; }
    bool isBool() const { return type == Bool; }
    bool isDouble() const { return type == Double; }
    bool isString() const { return type == String; }
    bool isArray() const { return type == Array && arrayValue != nullptr; }
    bool isObject() const { return type == Object && objectValue != nullptr; }
    bool isNumber() const { return type == Double || type == Bool; }

    QString toString() const { return QString(strValue); }
    double toDouble(bool* ok = nullptr) const { if (ok) *ok = (type == Double || type == Bool); return numValue; }
    uint64_t toULongLong() const { return isNumber() ? (uint64_t)numValue : 0; }
    bool toBool() const { if (type == Bool) return boolValue; if (isNumber()) return numValue != 0.0; return false; }
    QJsonObject toObject() const;
    QJsonArray toArray() const;

    static QJsonValue fromDouble(double v) { QJsonValue r; r.type = Double; r.numValue = v; return r; }
    static QJsonValue fromString(const std::string& v) { QJsonValue r; r.type = String; r.strValue = v; return r; }
    static QJsonValue fromBool(bool v) { QJsonValue r; r.type = Bool; r.boolValue = v; return r; }
    static QJsonValue fromArray(std::vector<QJsonValue> v) {
        QJsonValue r; r.type = Array; r.arrayValue = std::make_shared<std::vector<QJsonValue>>(std::move(v)); return r;
    }
    static QJsonValue fromObject(std::unordered_map<std::string, QJsonValue> v) {
        QJsonValue r; r.type = Object; r.objectValue = std::make_shared<std::unordered_map<std::string, QJsonValue>>(std::move(v)); return r;
    }
};

class QJsonObject {
public:
    QJsonObject() = default;
    QJsonObject(std::shared_ptr<std::unordered_map<std::string, QJsonValue>> map) : m_map(std::move(map)) {}
    bool isEmpty() const { return !m_map || m_map->empty(); }
    size_t size() const { return m_map ? m_map->size() : 0; }
    bool contains(const QString& key) const { return m_map && m_map->count(key.toStdString()) > 0; }
    QJsonValue value(const QString& key) const
    {
        if (!m_map) return {};
        auto it = m_map->find(key.toStdString());
        return it == m_map->end() ? QJsonValue{} : it->second;
    }
    QJsonValue operator[](const QString& key) const { return value(key); }
    QJsonValue value(const std::string& key) const { return value(QString(key)); }
    QJsonValue value(const char* key) const { return value(QString(key)); }
    QJsonArray toArray() const;   // 定义在 QJsonArray 之后
    QJsonObject toObject() const { return *this; }
    std::vector<std::string> keys() const
    {
        std::vector<std::string> out;
        if (m_map) for (const auto& kv : *m_map) out.push_back(kv.first);
        return out;
    }
private:
    std::shared_ptr<std::unordered_map<std::string, QJsonValue>> m_map;
};

class QJsonArray {
public:
    QJsonArray() = default;
    QJsonArray(std::shared_ptr<std::vector<QJsonValue>> vec) : m_vec(std::move(vec)) {}
    size_t size() const { return m_vec ? m_vec->size() : 0; }
    QJsonValue first() const { return m_vec && !m_vec->empty() ? (*m_vec)[0] : QJsonValue{}; }
    QJsonValue operator[](size_t i) const { return (m_vec && i < m_vec->size()) ? (*m_vec)[i] : QJsonValue{}; }
    QJsonObject toObject() const { return {}; }
private:
    std::shared_ptr<std::vector<QJsonValue>> m_vec;
};

struct QJsonParseError {
    int error = 0;
    int offset = 0;
    QString errorString() const { return QString(m_error.c_str()); }
    void setError(const char* msg, size_t offsetPos) { m_error = msg; offset = (int)offsetPos; error = 1; }
private:
    std::string m_error;
};

class QJsonDocument {
public:
    QJsonDocument() = default;
    explicit QJsonDocument(const QJsonValue& root) : m_root(root) {}
    static QJsonDocument fromJson(const QByteArray& data, QJsonParseError* error);
    bool isObject() const { return m_root.isObject(); }
    QJsonObject object() const { return m_root.isObject() ? QJsonObject(m_root.objectValue) : QJsonObject{}; }
    QJsonValue value() const { return m_root; }
private:
    QJsonValue m_root;
};

inline QJsonObject QJsonValue::toObject() const
{
    return isObject() ? QJsonObject(objectValue) : QJsonObject{};
}

inline QJsonArray QJsonValue::toArray() const
{
    return isArray() ? QJsonArray(arrayValue) : QJsonArray{};
}

} // namespace swt::edl
