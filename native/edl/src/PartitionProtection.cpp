#include "edl/PartitionProtection.h"
#include "edl/compatfs.h"

#include <unordered_set>
#include <algorithm>

namespace swt::edl {

QString normalizedPartitionName(QString name)
{
    name = QFileInfo(name.trimmed()).completeBaseName().toLower();
    if (name.endsWith("_a") || name.endsWith("_b")) {
        name = name.left(name.size() - 2);
    }
    return name;
}

QStringList protectedPartitionNames()
{
    // Violet/SmartTool baseband fingerprint and calibration backup policy,
    // plus its EDL sensitive-image list.
    return {
        "persist",
        "persistbak",
        "ocdt",
        "modemst1",
        "modemst2",
        "fsg",
        "fsc",
        "oplusdycnvbk",
        "oplusstanvbk",
        "oplusreserve4",
        "oplusreserve5",
        "param",
        "preisp_otp",
        "preisp_dt",
        "preisp_dt_bk"
    };
}

bool isProtectedPartitionName(const QString& name)
{
    static const std::unordered_set<std::string> names = [] {
        const QStringList values = protectedPartitionNames();
        std::unordered_set<std::string> set;
        set.reserve(values.size());
        for (const QString& v : values) set.insert(v.toStdString());
        return set;
    }();
    return names.count(normalizedPartitionName(name).toStdString()) != 0;
}

bool isProtectedPartitionMapping(const QString& label, const QString& filename)
{
    return isProtectedPartitionName(label) ||
           (!filename.trimmed().isEmpty() && isProtectedPartitionName(filename));
}

} // namespace swt::edl
