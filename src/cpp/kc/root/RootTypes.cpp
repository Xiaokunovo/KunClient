#include "kc/root/RootTypes.h"

namespace kc::root {

QString modelDisplayName(Y700Model model)
{
    switch (model) {
    case Y700Model::Gen1: return QStringLiteral("Y700 一代");
    case Y700Model::Gen2: return QStringLiteral("Y700 二代");
    case Y700Model::Gen3: return QStringLiteral("Y700 三代 · TB321");
    case Y700Model::Fourth: return QStringLiteral("Y700 四代 · TB322FC");
    case Y700Model::Gen5: return QStringLiteral("Y700 五代 · TB323FU");
    case Y700Model::Wuji: return QStringLiteral("Y700 无极 · TB324ZC");
    case Y700Model::Unknown: break;
    }
    return QStringLiteral("未识别机型");
}

QString modelKey(Y700Model model)
{
    switch (model) {
    case Y700Model::Gen1: return QStringLiteral("y700_1");
    case Y700Model::Gen2: return QStringLiteral("y700_2");
    case Y700Model::Gen3: return QStringLiteral("y700_3");
    case Y700Model::Fourth: return QStringLiteral("y700_4");
    case Y700Model::Gen5: return QStringLiteral("y700_5");
    case Y700Model::Wuji: return QStringLiteral("y700_5g");
    case Y700Model::Unknown: break;
    }
    return QString();
}

Y700Model modelFromKey(const QString& key)
{
    if (key == QStringLiteral("y700_1")) return Y700Model::Gen1;
    if (key == QStringLiteral("y700_2")) return Y700Model::Gen2;
    if (key == QStringLiteral("y700_3")) return Y700Model::Gen3;
    if (key == QStringLiteral("y700_4")) return Y700Model::Fourth;
    if (key == QStringLiteral("y700_5")) return Y700Model::Gen5;
    if (key == QStringLiteral("y700_5g")) return Y700Model::Wuji;
    return Y700Model::Unknown;
}

bool modelRootAvailable(Y700Model model)
{
    return model == Y700Model::Fourth || model == Y700Model::Gen5
           || model == Y700Model::Wuji;
}

QString modelResourceStatus(Y700Model model)
{
    switch (model) {
    case Y700Model::Wuji:
        return QStringLiteral("已内置无极专用引导、ABL 和 EFI；执行前核验 TB324ZC、内核与启动链。");
    case Y700Model::Gen5:
        return QStringLiteral("已内置双版本多镜像引导和 efisp；运行前核验 android16-6.12 / 4 KiB 与实际启动链。");
    case Y700Model::Fourth:
        return QStringLiteral("已内置引导、ABL 与修补工具；执行前核验实际内核及启动签名。");
    case Y700Model::Gen1:
    case Y700Model::Gen2:
    case Y700Model::Gen3:
    case Y700Model::Unknown:
        break;
    }
    return QStringLiteral("缺少本机型已核验的引导、免解 ABL 和内核适配资源，暂不能执行免解 Root。");
}

QString slotKey(SlotTarget slot)
{
    switch (slot) {
    case SlotTarget::A: return QStringLiteral("a");
    case SlotTarget::B: return QStringLiteral("b");
    case SlotTarget::Both: return QStringLiteral("ab");
    }
    return QStringLiteral("a");
}

SlotTarget slotFromKey(const QString& key)
{
    if (key.compare(QStringLiteral("b"), Qt::CaseInsensitive) == 0) return SlotTarget::B;
    if (key.compare(QStringLiteral("ab"), Qt::CaseInsensitive) == 0) return SlotTarget::Both;
    return SlotTarget::A;
}

QString slotDisplayName(SlotTarget slot)
{
    switch (slot) {
    case SlotTarget::A: return QStringLiteral("A");
    case SlotTarget::B: return QStringLiteral("B");
    case SlotTarget::Both: return QStringLiteral("A+B");
    }
    return QStringLiteral("A");
}

} // namespace kc::root
