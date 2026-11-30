// SPDX-License-Identifier: AGPL-3.0-or-later
#include "Panel.h"
#include "Theme.h"

namespace oscairn::standalone
{
    /// The panel at its design size; Panel scales it to fit.
    class Panel::Board : public juce::Component
    {
    public:
        explicit Board( const Layout& layout ) : layout_( layout )
        {
            setSize( layout.width, layout.height );
            for( const auto& c : layout.controls )
            {
                using Type = Layout::Control::Type;
                std::unique_ptr<juce::Component> component;
                switch( c.type )
                {
                case Type::Screen:
                    // The area the apps cover.
                    component = std::make_unique<juce::Component>();
                    screen_   = component.get();
                    break;
                case Type::Label: break; // drawn by paint()
                }
                if( component )
                {
                    addAndMakeVisible( *component );
                    placed_.emplace_back( component.get(), &c );
                    owned_.push_back( std::move( component ) );
                }
            }
            layOut( 0, 0 );
        }

        /// Sizes the board to the design plus `dx`, `dy` extra units, moving and sizing
        /// every element by its anchor.
        void layOut( int dx, int dy )
        {
            dx_ = dx;
            dy_ = dy;
            setSize( layout_.width + dx, layout_.height + dy );
            for( auto& [component, control] : placed_ )
                component->setBounds( control->anchor.place( control->rect, dx, dy ) );
            if( overlay_ ) overlay_->setBounds( screenBounds() );
            repaint();
        }
        juce::Rectangle<int> screenBounds() const { return screen_ ? screen_->getBounds() : getLocalBounds(); }
        juce::Component* overlay_ = nullptr; // a view over the screen

        void paint( juce::Graphics& g ) override
        {
            g.fillAll( ink(Ink::Background) );
            for( const auto& p : layout_.panels )
            {
                const auto r = p.anchor.place( p.rect, dx_, dy_ );
                g.setColour( ink(Ink::Raised).darker( 0.3f ) );
                g.fillRoundedRectangle( r.toFloat(), themeData().radius );
                g.setColour( ink(Ink::Muted) );
                g.setFont( juce::FontOptions( 13.0f*themeData().fontScale, juce::Font::bold ) );
                g.drawText( p.label, r.withHeight( 20 ), juce::Justification::centred );
            }
            g.setColour( ink(Ink::Text) );
            for( const auto& c : layout_.controls )
                if( c.type == Layout::Control::Type::Label )
                {
                    g.setFont( juce::FontOptions( (float)c.rect.getHeight() * 0.7f, juce::Font::bold ) );
                    g.drawText( c.label, c.anchor.place( c.rect, dx_, dy_ ), c.align );
                }
        }



    private:
        const Layout&                                 layout_;
        std::vector<std::unique_ptr<juce::Component>> owned_;
        std::vector<std::pair<juce::Component*, const Layout::Control*>> placed_;
        int                                           dx_ = 0, dy_ = 0;
        juce::Component*                              screen_ = nullptr;
    };

    Panel::Panel( Engine& engine, const Layout& layout ) : layout_( layout ),engine_(engine)
    {
        board_ = std::make_unique<Board>( layout_ );
        addAndMakeVisible( *board_ );
        addChildComponent(recovery_);
        startTimerHz( 30 );
    }

    Panel::~Panel() = default;

    void Panel::overlay( juce::Component* view )
    {
        if( overlay_ && overlay_ != view ) board_->removeChildComponent( overlay_ );
        overlay_ = board_->overlay_ = view;
        if( view ) { board_->addAndMakeVisible( view ); view->setBounds( board_->screenBounds() ); }
    }

    void Panel::setDesignSize( int width, int height )
    {
        designWidth_ = std::max( 1, width ); designHeight_ = std::max( 1, height );
        resized();
    }

    void Panel::paint( juce::Graphics& g )
    {
        g.fillAll( ink(Ink::Background).darker( 0.4f ) );
    }

    void Panel::resized()
    {
        recovery_.setBounds(dense(*this) ? getLocalBounds().removeFromTop(44).reduced(denseGap, 0) : getLocalBounds().removeFromTop(44).reduced(4)); // dense: a touch target tall, Restart in it
        // Scale the board to fit the tighter dimension. A stretching layout is laid out at its
        // design size and takes the space left in the other, which may be less than the layout's
        // own size: its elements move and stretch by their anchors. Otherwise the board is centered.
        const bool stretch = layout_.resize == Layout::Resize::Stretch;
        const auto scale = stretch ? juce::jmin( getWidth() / (float)designWidth_, getHeight() / (float)designHeight_ )
                                   : juce::jmin( getWidth() / (float)layout_.width, getHeight() / (float)layout_.height );
        if( scale <= 0.0f )
            return;
        if( stretch )
        {
            // Rounded up, so a fractional scale leaves no strip unfilled.
            board_->layOut( (int)std::ceil( getWidth() / scale - .01f ) - layout_.width, (int)std::ceil( getHeight() / scale - .01f ) - layout_.height );
            board_->setTransform( juce::AffineTransform::scale( scale ) );
            return;
        }
        const auto x = ( getWidth() - layout_.width * scale ) / 2.0f, y = ( getHeight() - layout_.height * scale ) / 2.0f;
        board_->setTransform( juce::AffineTransform::scale( scale ).translated( x, y ) );
    }

    void Panel::timerCallback()
    {
        const auto disconnected=!engine_.connected();
        board_->setEnabled(!disconnected && !engine_.soundBusy());
        recovery_.update();
    }
}
