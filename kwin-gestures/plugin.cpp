// ArkaOS touchpad gestures, a KWin binary plugin.
// Must be rebuilt for every KWin release (the Containerfile stage and its guard do that check).

#include "decision.h"

#include <KConfigGroup>
#include <KConfigWatcher>
#include <KSharedConfig>

#include <QAction>
#include <QDBusConnection>
#include <QDBusMessage>
#include <QDBusPendingCall>
#include <QLoggingCategory>

#include <string_view>

#include <input.h>
#include <plugin.h>
#include <virtualdesktops.h>

// moc cannot see through KWin's PluginFactory_iid macro, so CMake reads the same version
// from config-kwin.h and passes the finished string. The assert keeps the two in step.
#ifndef ARKA_PLUGIN_IID
#define ARKA_PLUGIN_IID PluginFactory_iid
#endif
static_assert(std::string_view(ARKA_PLUGIN_IID) == std::string_view(PluginFactory_iid), "plugin IID differs from this KWin's");

Q_LOGGING_CATEGORY(ARKA_GESTURES, "arka.gestures", QtInfoMsg)

namespace
{
using ArkaGestures::Action;
using ArkaGestures::Direction;

class ArkaGesturesPlugin : public KWin::Plugin
{
    Q_OBJECT
public:
    ArkaGesturesPlugin()
    {
        m_config = KSharedConfig::openConfig(QStringLiteral("kwinrc"));
        m_watcher = KConfigWatcher::create(m_config);
        connect(m_watcher.data(), &KConfigWatcher::configChanged, this, [this](const KConfigGroup &group) {
            if (group.name() == QLatin1String("ArkaGestures")) {
                reload();
            }
        });
        reload();

        m_overview = makeAction(Direction::Up, KWin::SwipeDirection::Up);
        m_showDesktop = makeAction(Direction::Down, KWin::SwipeDirection::Down);
    }

private:
    QAction *makeAction(Direction direction, KWin::SwipeDirection kwinDirection)
    {
        auto *action = new QAction(this);
        connect(action, &QAction::triggered, this, [this, direction]() {
            trigger(direction);
        });
        KWin::input()->registerTouchpadSwipeShortcut(kwinDirection, 3, action);
        return action;
    }

    void reload()
    {
        m_config->reparseConfiguration();
        m_enabled = m_config->group(QStringLiteral("ArkaGestures")).readEntry("Enabled", true);
        qCInfo(ARKA_GESTURES) << "gestures" << (m_enabled ? "on" : "off");
    }

    void trigger(Direction direction)
    {
        const auto *manager = KWin::VirtualDesktopManager::self();
        const int gridHeight = manager ? manager->grid().height() : 1;
        const Action action = ArkaGestures::decide(3, direction, gridHeight, m_enabled);
        if (action == Action::None) {
            return;
        }
        const QString name = QString::fromLatin1(ArkaGestures::shortcutName(action));
        qCInfo(ARKA_GESTURES) << "three fingers" << (direction == Direction::Up ? "up" : "down") << "->" << name;

        // kglobalaccel lives inside KWin, so a blocking call would wait for ourselves.
        QDBusMessage message = QDBusMessage::createMethodCall(
            QStringLiteral("org.kde.kglobalaccel"),
            QStringLiteral("/component/kwin"),
            QStringLiteral("org.kde.kglobalaccel.Component"),
            QStringLiteral("invokeShortcut"));
        message << name;
        QDBusConnection::sessionBus().asyncCall(message);
    }

    KSharedConfig::Ptr m_config;
    KConfigWatcher::Ptr m_watcher;
    bool m_enabled = true;
    QAction *m_overview = nullptr;
    QAction *m_showDesktop = nullptr;
};

class ArkaGesturesFactory : public KWin::PluginFactory
{
    Q_OBJECT
    Q_PLUGIN_METADATA(IID ARKA_PLUGIN_IID FILE "metadata.json")
    // Without this, KWin's qobject_cast to PluginFactory fails and it refuses the plugin
    // ("Failed to get plugin factory"), the same as KWin's own plugins declare it.
    Q_INTERFACES(KWin::PluginFactory)

public:
    std::unique_ptr<KWin::Plugin> create() const override
    {
        return std::make_unique<ArkaGesturesPlugin>();
    }
};

} // namespace

#include "plugin.moc"
